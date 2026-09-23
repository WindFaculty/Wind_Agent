//! Deterministic router crash-injection points (P02 A06).
//!
//! Crash tests spawn a helper router process with
//! `WIND_ROUTER_FAULT_POINT=<name>`; the process aborts exactly at the named
//! budget boundary. Injection is inert unless the environment variable is set,
//! so production paths carry no behaviour change.
//!
//! The budget windows are deliberately named after the durable step they
//! surround, not the in-memory accounting:
//!
//! ```text
//! budget_after_reserve   the journal holds the reservation, no provider call yet
//! budget_before_settle   the provider completed, the observed cost is not committed
//! budget_after_settle    the durable settlement is committed
//! ```

/// A budget crash boundary used by the A06 matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouterFaultPoint {
    BudgetAfterReserve,
    BudgetBeforeSettle,
    BudgetAfterSettle,
}

impl RouterFaultPoint {
    pub const fn name(self) -> &'static str {
        match self {
            RouterFaultPoint::BudgetAfterReserve => "budget_after_reserve",
            RouterFaultPoint::BudgetBeforeSettle => "budget_before_settle",
            RouterFaultPoint::BudgetAfterSettle => "budget_after_settle",
        }
    }
}

/// The environment variable read by helper processes.
pub const FAULT_ENV: &str = "WIND_ROUTER_FAULT_POINT";

/// Return the configured fault point, if any.
pub fn configured_fault_point() -> Option<String> {
    std::env::var(FAULT_ENV)
        .ok()
        .filter(|value| !value.is_empty())
}

/// Abort the process when the configured fault point matches.
///
/// `abort` (no unwinding, no cleanup) matches a killed process so the recovery
/// path is exercised rather than an orderly shutdown.
pub fn crash_if(point: RouterFaultPoint) {
    if configured_fault_point().as_deref() == Some(point.name()) {
        eprintln!("wind-router fault injection: aborting at {}", point.name());
        std::process::abort();
    }
}
