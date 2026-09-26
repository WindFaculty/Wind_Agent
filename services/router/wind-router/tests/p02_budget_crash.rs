//! P02 item 5 / A06 / A07 — durable budget across real process crashes.
//!
//! A real `wind-router` process is aborted at each budget window with the
//! production fault points, then restarted over the same SQLite ledger. The
//! provider is a local fault server, so the crash matrix is deterministic and
//! no live key is required.
//!
//! * `budget_after_reserve`   — the hold survives, no provider call happened.
//! * `budget_before_settle`   — the provider completed; the observed cost was
//!   never committed, so the conservative bound must keep counting.
//! * `budget_after_settle`    — the settlement is durable and recovered once,
//!   never charged twice.
//! * Two routers sharing one ledger enforce the shared cap (A07).

#![allow(clippy::result_large_err)]

mod support;

use std::path::Path;
use std::time::Duration;

use support::{
    create_request, wait_until, write_router_config, ChildRouter, FaultMode, FaultServer,
};
use wind_model::domain::ProviderErrorKind;
use wind_router::budget_journal::SqliteBudgetJournal;
use wind_router::{BudgetJournal, BudgetPolicy, RequestState};

const PAID_MODEL: &str = "openrouter/openai/gpt-5.1";
/// `gpt-5.1` costs $1.25/M input and $10/M output, so 1000 input + 100 output
/// tokens estimate to $0.00225.
const ESTIMATE_USD: f64 = 0.00225;
const CAP_USD: f64 = 0.004;

fn journal_state(path: &Path) -> wind_router::BudgetJournalState {
    SqliteBudgetJournal::open(path)
        .expect("open journal")
        .load()
        .expect("load journal")
}

fn journal_snapshot(path: &Path) -> wind_router::BudgetSnapshot {
    SqliteBudgetJournal::open(path)
        .expect("open journal")
        .snapshot(BudgetPolicy {
            cap_usd: CAP_USD,
            max_inflight: 4,
        })
        .expect("snapshot journal")
}

/// Stand in for the heartbeat grace elapsing after a process died (H8).
///
/// A generation is alive while it keeps stamping a heartbeat from `reserve()`, and
/// a router that aborts leaves a fresh one behind, so `load()` leaves its rows
/// `Held` until the grace passes. That is the intended behaviour — a booting peer
/// must not touch a peer that is still admitting — and a test cannot wait fifteen
/// minutes for it. Ageing the heartbeat row is exactly what the elapsed time
/// would do, and it is the only clock these tests do not control.
fn expire_generation_heartbeats(path: &Path) {
    rusqlite::Connection::open(path)
        .expect("open the journal file")
        .execute(
            "UPDATE router_budget_generations SET heartbeat_at_utc = '2000-01-01T00:00:00Z'",
            [],
        )
        .expect("age every generation heartbeat");
}

fn wait_terminal(router: &ChildRouter, id: &str) -> wind_router::RequestStatusResponse {
    let admin = router.admin();
    wait_until(
        Duration::from_secs(20),
        || {
            let status = admin.status(id).unwrap();
            if status.state.is_terminal() {
                Some(status)
            } else {
                None
            }
        },
        &format!("{id} to terminate"),
    )
    .expect("the request must terminate")
}

#[test]
fn p02_a06_crash_after_reserve_keeps_the_hold_and_blocks_overspend() {
    let dir = tempfile::tempdir().unwrap();
    let server = FaultServer::start(FaultMode::Success {
        text: "ok".to_string(),
        cost: Some(0.0001),
    });
    let ledger = dir.path().join("budget.db");
    let config = write_router_config(
        dir.path(),
        &server.endpoint(),
        PAID_MODEL,
        200,
        &ledger,
        CAP_USD,
        4,
        1,
    );
    let db = dir.path().join("router.db");

    let mut crashed = ChildRouter::spawn_raw(
        &db,
        &config,
        &[(
            "WIND_ROUTER_FAULT_POINT",
            "budget_after_reserve".to_string(),
        )],
    );
    crashed.wait_healthy().expect("crashed router was healthy");
    crashed
        .admin()
        .submit(&create_request(
            "a06-reserve",
            PAID_MODEL,
            1000,
            100,
            Some(1000),
        ))
        .expect("submit accepted");
    let exit = crashed
        .wait_for_exit(Duration::from_secs(30))
        .expect("the router aborts at the reserve window");
    assert!(!exit.success(), "the fault point aborts the process");
    assert_eq!(
        server.hits(),
        0,
        "no provider call happened before the crash"
    );

    // The durable journal kept the hold. Reading it now converts the dead
    // process's Held row into an Unknown upper bound.
    expire_generation_heartbeats(&ledger);
    let state = journal_state(&ledger);
    assert_eq!(state.settled_usd, 0.0);
    assert_eq!(state.unresolved.len(), 1, "{state:?}");
    let (id, bound) = &state.unresolved[0];
    assert_eq!(id, "a06-reserve");
    assert!((bound - ESTIMATE_USD).abs() < 1e-9, "bound {bound}");

    // Let the crashed request's deadline pass so recovery expires it, then
    // restart over the same ledger.
    std::thread::sleep(Duration::from_millis(1300));
    let restarted = ChildRouter::spawn(&db, &config, &[]);
    restarted
        .admin()
        .submit(&create_request("a06-next", PAID_MODEL, 1000, 100, None))
        .expect("submit accepted");
    let refused = wait_terminal(&restarted, "a06-next");
    assert_eq!(refused.state, RequestState::Failed, "{refused:?}");
    assert_eq!(
        refused.error.map(|error| error.kind),
        Some(ProviderErrorKind::Quota),
        "the unknown upper bound still counts against the cap"
    );
    assert_eq!(
        server.hits(),
        0,
        "a request that would cross the cap never reaches the provider"
    );
}

#[test]
fn p02_a06_crash_after_provider_before_settlement_does_not_free_budget() {
    let dir = tempfile::tempdir().unwrap();
    let server = FaultServer::start(FaultMode::Success {
        text: "ok".to_string(),
        cost: Some(0.0001),
    });
    let ledger = dir.path().join("budget.db");
    let config = write_router_config(
        dir.path(),
        &server.endpoint(),
        PAID_MODEL,
        200,
        &ledger,
        CAP_USD,
        4,
        1,
    );
    let db = dir.path().join("router.db");

    let mut crashed = ChildRouter::spawn_raw(
        &db,
        &config,
        &[(
            "WIND_ROUTER_FAULT_POINT",
            "budget_before_settle".to_string(),
        )],
    );
    crashed.wait_healthy().expect("crashed router was healthy");
    crashed
        .admin()
        .submit(&create_request(
            "a06-dispatch",
            PAID_MODEL,
            1000,
            100,
            Some(1000),
        ))
        .expect("submit accepted");
    let exit = crashed
        .wait_for_exit(Duration::from_secs(30))
        .expect("the router aborts before the settlement commits");
    assert!(!exit.success());
    assert_eq!(
        server.hits(),
        1,
        "the provider was paid before the crash window"
    );

    std::thread::sleep(Duration::from_millis(1300));
    expire_generation_heartbeats(&ledger);
    let state = journal_state(&ledger);
    assert_eq!(state.settled_usd, 0.0, "the cost was never committed");
    assert_eq!(state.unresolved.len(), 1, "{state:?}");
    assert!((state.unresolved[0].1 - ESTIMATE_USD).abs() < 1e-9);

    let restarted = ChildRouter::spawn(&db, &config, &[]);
    restarted
        .admin()
        .submit(&create_request("a06-after", PAID_MODEL, 1000, 100, None))
        .expect("submit accepted");
    let refused = wait_terminal(&restarted, "a06-after");
    assert_eq!(refused.state, RequestState::Failed, "{refused:?}");
    assert_eq!(
        refused.error.map(|error| error.kind),
        Some(ProviderErrorKind::Quota)
    );
    assert_eq!(
        server.hits(),
        1,
        "a potentially paid attempt is never replayed blindly"
    );
}

#[test]
fn p02_a06_crash_after_settlement_recovers_the_cost_exactly_once() {
    let dir = tempfile::tempdir().unwrap();
    let server = FaultServer::start(FaultMode::Success {
        text: "ok".to_string(),
        cost: Some(0.0001),
    });
    let ledger = dir.path().join("budget.db");
    let config = write_router_config(
        dir.path(),
        &server.endpoint(),
        PAID_MODEL,
        200,
        &ledger,
        CAP_USD,
        4,
        1,
    );
    let db = dir.path().join("router.db");

    let mut crashed = ChildRouter::spawn_raw(
        &db,
        &config,
        &[("WIND_ROUTER_FAULT_POINT", "budget_after_settle".to_string())],
    );
    crashed.wait_healthy().expect("crashed router was healthy");
    crashed
        .admin()
        .submit(&create_request(
            "a06-settled",
            PAID_MODEL,
            1000,
            100,
            Some(1000),
        ))
        .expect("submit accepted");
    let exit = crashed
        .wait_for_exit(Duration::from_secs(30))
        .expect("the router aborts after the settlement commits");
    assert!(!exit.success());
    assert_eq!(server.hits(), 1);

    std::thread::sleep(Duration::from_millis(1300));
    let state = journal_state(&ledger);
    assert!(
        (state.settled_usd - 0.0001).abs() < 1e-12,
        "the observed cost is durable: {state:?}"
    );
    assert!(state.unresolved.is_empty(), "{state:?}");

    let restarted = ChildRouter::spawn(&db, &config, &[]);
    restarted
        .admin()
        .submit(&create_request("a06-next", PAID_MODEL, 1000, 100, None))
        .expect("submit accepted");
    let succeeded = wait_terminal(&restarted, "a06-next");
    assert_eq!(succeeded.state, RequestState::Succeeded, "{succeeded:?}");
    assert_eq!(server.hits(), 2);

    let state = journal_state(&ledger);
    assert!(
        (state.settled_usd - 0.0002).abs() < 1e-9,
        "two settlements once each (never the crashed one twice): {state:?}"
    );
    assert!(state.unresolved.is_empty(), "{state:?}");
}

#[test]
fn p02_a07_two_routers_sharing_one_ledger_respect_the_shared_cap() {
    let dir = tempfile::tempdir().unwrap();
    // The stable request must still hold its reservation while beta tries to
    // admit, so the fault server delays its answer.
    let server = FaultServer::start(FaultMode::DelayedSuccess {
        text: "ok".to_string(),
        cost: Some(0.0001),
        delay_ms: 1500,
    });
    let ledger = dir.path().join("shared-budget.db");
    let stable_dir = dir.path().join("stable");
    let beta_dir = dir.path().join("beta");
    std::fs::create_dir_all(&stable_dir).unwrap();
    std::fs::create_dir_all(&beta_dir).unwrap();

    let stable_config = write_router_config(
        &stable_dir,
        &server.endpoint(),
        PAID_MODEL,
        200,
        &ledger,
        CAP_USD,
        4,
        1,
    );
    let beta_config = write_router_config(
        &beta_dir,
        &server.endpoint(),
        PAID_MODEL,
        200,
        &ledger,
        CAP_USD,
        4,
        1,
    );
    let stable = ChildRouter::spawn(&stable_dir.join("router.db"), &stable_config, &[]);
    let beta = ChildRouter::spawn(&beta_dir.join("router.db"), &beta_config, &[]);

    stable
        .admin()
        .submit(&create_request("a07-stable", PAID_MODEL, 1000, 100, None))
        .expect("stable submit accepted");
    wait_until(
        Duration::from_secs(10),
        || {
            let snapshot = journal_snapshot(&ledger);
            if snapshot.inflight >= 1 {
                Some(snapshot)
            } else {
                None
            }
        },
        "the stable reservation to become durable",
    )
    .expect("the stable hold is durable");

    beta.admin()
        .submit(&create_request("a07-beta", PAID_MODEL, 1000, 100, None))
        .expect("beta submit accepted");
    let refused = wait_terminal(&beta, "a07-beta");
    assert_eq!(refused.state, RequestState::Failed, "{refused:?}");
    assert_eq!(
        refused.error.map(|error| error.kind),
        Some(ProviderErrorKind::Quota),
        "beta cannot spend past the shared cap"
    );
    assert!(
        server.hits() <= 1,
        "the refused beta request never dispatched: {} hits",
        server.hits()
    );

    let succeeded = wait_terminal(&stable, "a07-stable");
    assert_eq!(succeeded.state, RequestState::Succeeded, "{succeeded:?}");
    let state = journal_state(&ledger);
    assert!(
        (state.settled_usd - 0.0001).abs() < 1e-9,
        "one shared settlement: {state:?}"
    );
    let snapshot = journal_snapshot(&ledger);
    assert!(
        snapshot.committed_upper_bound_usd() <= CAP_USD + 1e-9,
        "the shared cap holds from both processes: {snapshot:?}"
    );
}
