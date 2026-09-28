//! Routing budget and attempt ledger: bounded fallback accounting and route
//! loop prevention.
//!
//! The ledger is per logical request. It bounds the total number of physical
//! provider attempts, the number of provider switches and the number of model
//! switches, and it refuses to re-enter a route that was already abandoned for
//! another candidate (no `A -> B -> A` ping-pong).

use crate::domain::ProviderErrorKind;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

/// Budget knobs for one logical request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoutingBudgetPolicy {
    /// Hard ceiling on physical provider attempts across all candidates.
    pub max_total_attempts: u32,
    /// Hard ceiling on provider switches after a failed route.
    pub max_provider_switches: u32,
    /// Hard ceiling on model switches after a failed route.
    pub max_model_switches: u32,
}

impl Default for RoutingBudgetPolicy {
    fn default() -> Self {
        Self {
            max_total_attempts: 6,
            max_provider_switches: 3,
            max_model_switches: 3,
        }
    }
}

/// One dispatchable route: provider instance + catalog model.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct RouteKey {
    pub instance_id: String,
    pub provider_id: String,
    pub model_id: String,
}

impl RouteKey {
    pub fn new(
        instance_id: impl Into<String>,
        provider_id: impl Into<String>,
        model_id: impl Into<String>,
    ) -> Self {
        Self {
            instance_id: instance_id.into(),
            provider_id: provider_id.into(),
            model_id: model_id.into(),
        }
    }
}

/// Why the ledger refused another dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetRejection {
    DeadlineExceeded,
    TotalAttemptsExhausted,
    ProviderSwitchesExhausted,
    ModelSwitchesExhausted,
    RouteAlreadyAbandoned,
}

impl BudgetRejection {
    pub const fn reason(self) -> &'static str {
        match self {
            BudgetRejection::DeadlineExceeded => "overall request deadline exceeded",
            BudgetRejection::TotalAttemptsExhausted => "total attempt budget exhausted",
            BudgetRejection::ProviderSwitchesExhausted => "provider switch budget exhausted",
            BudgetRejection::ModelSwitchesExhausted => "model switch budget exhausted",
            BudgetRejection::RouteAlreadyAbandoned => {
                "route was already abandoned; refusing to re-enter it"
            }
        }
    }

    /// How a rejection is classified when it *is* the reported outcome.
    ///
    /// A deadline is a timeout. Reporting it as a provider outage classifies the
    /// request as `PROVIDER_INTERNAL`, which is a different fact: it says the
    /// provider is broken rather than that the caller ran out of time, and it
    /// hides the cause from every metric keyed on the public error code.
    pub const fn error_kind(self) -> ProviderErrorKind {
        match self {
            BudgetRejection::DeadlineExceeded => ProviderErrorKind::Timeout,
            // Every remaining rejection means "no compatible route left to try",
            // which is what an exhausted service is.
            BudgetRejection::TotalAttemptsExhausted
            | BudgetRejection::ProviderSwitchesExhausted
            | BudgetRejection::ModelSwitchesExhausted
            | BudgetRejection::RouteAlreadyAbandoned => ProviderErrorKind::ServiceUnavailable,
        }
    }
}

/// Per-request attempt accounting.
#[derive(Debug)]
pub struct AttemptLedger {
    budget: RoutingBudgetPolicy,
    deadline: Instant,
    total_attempts: u32,
    per_route: BTreeMap<RouteKey, u32>,
    last_route: Option<RouteKey>,
    abandoned: BTreeSet<RouteKey>,
    provider_switches: u32,
    model_switches: u32,
    history: Vec<RouteKey>,
}

impl AttemptLedger {
    pub fn new(budget: RoutingBudgetPolicy, deadline: Instant) -> Self {
        Self {
            budget,
            deadline,
            total_attempts: 0,
            per_route: BTreeMap::new(),
            last_route: None,
            abandoned: BTreeSet::new(),
            provider_switches: 0,
            model_switches: 0,
            history: Vec::new(),
        }
    }

    /// Check the budget and reserve one physical attempt on `route`.
    ///
    /// All-or-nothing: on `Err` no counter has been mutated. A refused switch
    /// burns no provider or model switch token and abandons no route, so the
    /// caller can keep trying candidates without the budget silently tightening.
    pub fn authorize(&mut self, route: &RouteKey, now: Instant) -> Result<(), BudgetRejection> {
        if now >= self.deadline {
            return Err(BudgetRejection::DeadlineExceeded);
        }
        if self.total_attempts >= self.budget.max_total_attempts {
            return Err(BudgetRejection::TotalAttemptsExhausted);
        }
        let switching = self.last_route.as_ref().is_some_and(|last| last != route);
        if switching {
            if self.abandoned.contains(route) {
                return Err(BudgetRejection::RouteAlreadyAbandoned);
            }
            let last = self.last_route.as_ref().expect("checked above");
            let provider_switch = last.provider_id != route.provider_id;
            let model_switch = last.model_id != route.model_id;
            if provider_switch && self.provider_switches >= self.budget.max_provider_switches {
                return Err(BudgetRejection::ProviderSwitchesExhausted);
            }
            if model_switch && self.model_switches >= self.budget.max_model_switches {
                return Err(BudgetRejection::ModelSwitchesExhausted);
            }
            if provider_switch {
                self.provider_switches += 1;
            }
            if model_switch {
                self.model_switches += 1;
            }
            self.abandoned.insert(last.clone());
        }
        self.total_attempts += 1;
        *self.per_route.entry(route.clone()).or_insert(0) += 1;
        self.last_route = Some(route.clone());
        self.history.push(route.clone());
        Ok(())
    }

    pub fn attempts_for_route(&self, route: &RouteKey) -> u32 {
        self.per_route.get(route).copied().unwrap_or(0)
    }

    pub fn total_attempts(&self) -> u32 {
        self.total_attempts
    }

    pub fn provider_switches(&self) -> u32 {
        self.provider_switches
    }

    pub fn model_switches(&self) -> u32 {
        self.model_switches
    }

    pub fn history(&self) -> &[RouteKey] {
        &self.history
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn ledger(max_total: u32) -> (AttemptLedger, Instant) {
        let now = Instant::now();
        (
            AttemptLedger::new(
                RoutingBudgetPolicy {
                    max_total_attempts: max_total,
                    max_provider_switches: 2,
                    max_model_switches: 2,
                },
                now + Duration::from_secs(60),
            ),
            now,
        )
    }

    fn route(instance: &str, provider: &str, model: &str) -> RouteKey {
        RouteKey::new(instance, provider, model)
    }

    /// G4.2: a deadline refusal is a timeout, not a provider outage. Reporting
    /// it as `ServiceUnavailable` filed it as `PROVIDER_INTERNAL`, which says
    /// the provider is broken rather than that the caller ran out of time.
    #[test]
    fn a_deadline_refusal_is_classified_as_a_timeout() {
        assert_eq!(
            BudgetRejection::DeadlineExceeded.error_kind(),
            ProviderErrorKind::Timeout
        );
        for rejection in [
            BudgetRejection::TotalAttemptsExhausted,
            BudgetRejection::ProviderSwitchesExhausted,
            BudgetRejection::ModelSwitchesExhausted,
            BudgetRejection::RouteAlreadyAbandoned,
        ] {
            assert_eq!(
                rejection.error_kind(),
                ProviderErrorKind::ServiceUnavailable,
                "{} means no compatible route was left to try",
                rejection.reason()
            );
        }
    }

    #[test]
    fn same_route_retries_do_not_count_as_switches() {
        let (mut ledger, now) = ledger(6);
        let a = route("a", "p1", "m1");
        ledger.authorize(&a, now).unwrap();
        ledger.authorize(&a, now).unwrap();
        assert_eq!(ledger.total_attempts(), 2);
        assert_eq!(ledger.attempts_for_route(&a), 2);
        assert_eq!(ledger.provider_switches(), 0);
        assert_eq!(ledger.model_switches(), 0);
    }

    #[test]
    fn provider_and_model_switches_are_counted_once_each() {
        let (mut ledger, now) = ledger(6);
        let a = route("a", "p1", "m1");
        let b = route("b", "p2", "m2");
        ledger.authorize(&a, now).unwrap();
        ledger.authorize(&b, now).unwrap();
        assert_eq!(ledger.provider_switches(), 1);
        assert_eq!(ledger.model_switches(), 1);
        assert_eq!(ledger.history(), &[a, b]);
    }

    #[test]
    fn route_ping_pong_is_refused() {
        let (mut ledger, now) = ledger(6);
        let a = route("a", "p1", "m1");
        let b = route("b", "p2", "m2");
        ledger.authorize(&a, now).unwrap();
        ledger.authorize(&b, now).unwrap();
        assert_eq!(
            ledger.authorize(&a, now),
            Err(BudgetRejection::RouteAlreadyAbandoned)
        );
    }

    #[test]
    fn total_attempt_budget_is_enforced() {
        let (mut ledger, now) = ledger(2);
        let a = route("a", "p1", "m1");
        let b = route("b", "p2", "m2");
        let c = route("c", "p3", "m3");
        ledger.authorize(&a, now).unwrap();
        ledger.authorize(&b, now).unwrap();
        assert_eq!(
            ledger.authorize(&c, now),
            Err(BudgetRejection::TotalAttemptsExhausted)
        );
    }

    #[test]
    fn switch_budget_is_enforced() {
        let (mut ledger, now) = ledger(10);
        let a = route("a", "p1", "m1");
        let b = route("b", "p2", "m2");
        let c = route("c", "p3", "m3");
        ledger.authorize(&a, now).unwrap();
        ledger.authorize(&b, now).unwrap();
        ledger.authorize(&c, now).unwrap();
        let d = route("d", "p4", "m4");
        assert_eq!(
            ledger.authorize(&d, now),
            Err(BudgetRejection::ProviderSwitchesExhausted)
        );
    }

    #[test]
    fn deadline_is_enforced() {
        let now = Instant::now();
        let mut ledger = AttemptLedger::new(
            RoutingBudgetPolicy::default(),
            now + Duration::from_millis(10),
        );
        let a = route("a", "p1", "m1");
        assert_eq!(
            ledger.authorize(&a, now + Duration::from_millis(11)),
            Err(BudgetRejection::DeadlineExceeded)
        );
        assert_eq!(ledger.total_attempts(), 0);
    }

    #[test]
    fn rejected_switch_does_not_burn_switch_tokens() {
        let (mut ledger, now) = ledger(10);
        let a = route("a", "p1", "m1");
        let b = route("b", "p1", "m2");
        let c = route("c", "p2", "m2");
        let d = route("d", "p2", "m3");
        for r in [&a, &b, &c, &d] {
            ledger.authorize(r, now).unwrap();
        }
        assert_eq!(ledger.provider_switches(), 1);
        assert_eq!(ledger.model_switches(), 2);
        let refused = route("e", "p3", "m4");
        assert_eq!(
            ledger.authorize(&refused, now),
            Err(BudgetRejection::ModelSwitchesExhausted)
        );
        assert_eq!(ledger.provider_switches(), 1);
        assert_eq!(ledger.model_switches(), 2);
        assert_eq!(ledger.total_attempts(), 4);
        assert_eq!(ledger.attempts_for_route(&refused), 0);
        assert_eq!(ledger.history(), &[a, b, c, d]);
    }

    #[test]
    fn model_switch_rejection_keeps_the_provider_switch_token() {
        let (mut ledger, now) = ledger(10);
        let a = route("a", "p1", "m1");
        let b = route("b", "p1", "m2");
        let c = route("c", "p2", "m2");
        let d = route("d", "p2", "m3");
        for r in [&a, &b, &c, &d] {
            ledger.authorize(r, now).unwrap();
        }
        // The model budget binds while the provider budget still has room, so this
        // refusal must not spend the provider token.
        let refused = route("e", "p3", "m4");
        assert_eq!(
            ledger.authorize(&refused, now),
            Err(BudgetRejection::ModelSwitchesExhausted)
        );
        let f = route("f", "p3", "m3");
        ledger.authorize(&f, now).unwrap();
        assert_eq!(ledger.provider_switches(), 2);
        assert_eq!(ledger.model_switches(), 2);
        let g = route("g", "p4", "m3");
        assert_eq!(
            ledger.authorize(&g, now),
            Err(BudgetRejection::ProviderSwitchesExhausted)
        );
    }

    #[test]
    fn refused_switch_does_not_abandon_the_previous_route() {
        let (mut ledger, now) = ledger(10);
        let a = route("a", "p1", "m1");
        let b = route("b", "p1", "m2");
        let c = route("c", "p2", "m2");
        let d = route("d", "p2", "m3");
        for r in [&a, &b, &c, &d] {
            ledger.authorize(r, now).unwrap();
        }
        let refused = route("e", "p3", "m4");
        assert_eq!(
            ledger.authorize(&refused, now),
            Err(BudgetRejection::ModelSwitchesExhausted)
        );
        // `d` is still the live route and still usable.
        ledger.authorize(&d, now).unwrap();
        let f = route("f", "p3", "m3");
        ledger.authorize(&f, now).unwrap();
        assert_eq!(ledger.history(), &[a, b, c, d.clone(), d.clone(), f]);
        // Abandoning `d` is the successful switch's doing, not the refusal's.
        assert_eq!(
            ledger.authorize(&d, now),
            Err(BudgetRejection::RouteAlreadyAbandoned)
        );
    }
}
