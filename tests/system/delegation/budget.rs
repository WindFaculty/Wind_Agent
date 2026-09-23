//! WA04-T03 / WA04.P4: parent-child budget reservations.
//!
//! A retry never reserves twice, unknown usage keeps the reservation held, and
//! a child cannot exceed the parent policy.

use wind_agent::{BudgetAmount, BudgetError, BudgetLedger};
use wind_kernel::TaskId;

fn task(id: &str) -> TaskId {
    TaskId::new(id).expect("canonical task id")
}

#[test]
fn wa04_t03_retry_does_not_reserve_twice_or_reset_the_total() {
    let mut ledger = BudgetLedger::new();
    let parent = task("tsk_parent");
    let child = task("tsk_child");
    ledger.register(parent.clone(), BudgetAmount::new(4, 8, 400));

    let first = ledger
        .reserve(&parent, &child, BudgetAmount::new(2, 4, 200))
        .unwrap();
    let again = ledger
        .reserve(&parent, &child, BudgetAmount::new(2, 4, 200))
        .unwrap();
    assert_eq!(first, again);
    assert_eq!(
        ledger.account(&parent).unwrap().reserved,
        BudgetAmount::new(2, 4, 200)
    );

    ledger.retry(&first).unwrap();
    assert_eq!(
        ledger.account(&parent).unwrap().reserved,
        BudgetAmount::new(2, 4, 200),
        "retry neither doubles the reserve nor resets accumulated cost"
    );
}

#[test]
fn wa04_t03_unknown_usage_keeps_the_budget_held() {
    let mut ledger = BudgetLedger::new();
    let parent = task("tsk_parent");
    let child = task("tsk_child");
    ledger.register(parent.clone(), BudgetAmount::new(10, 10, 1000));
    let reservation = ledger
        .reserve(&parent, &child, BudgetAmount::new(3, 3, 300))
        .unwrap();
    ledger
        .settle(&reservation, BudgetAmount::ZERO, true)
        .unwrap();

    let account = ledger.account(&parent).unwrap();
    assert!(account.usage_unknown);
    assert_eq!(account.available(), BudgetAmount::new(7, 7, 700));
}

#[test]
fn wa04_t03_a_child_cannot_exceed_the_parent_policy() {
    let mut ledger = BudgetLedger::new();
    let parent = task("tsk_parent");
    let child = task("tsk_child");
    ledger.register(parent.clone(), BudgetAmount::new(1, 1, 100));
    let error = ledger
        .reserve(&parent, &child, BudgetAmount::new(2, 1, 100))
        .unwrap_err();
    assert!(matches!(error, BudgetError::Exhausted { .. }));
    assert_eq!(
        ledger.account(&parent).unwrap().available(),
        BudgetAmount::new(1, 1, 100)
    );
}

#[test]
fn wa04_p4_settling_underspend_returns_budget_to_the_pool() {
    let mut ledger = BudgetLedger::new();
    let parent = task("tsk_parent");
    let child = task("tsk_child");
    ledger.register(parent.clone(), BudgetAmount::new(5, 5, 500));
    let reservation = ledger
        .reserve(&parent, &child, BudgetAmount::new(4, 4, 400))
        .unwrap();
    ledger
        .settle(&reservation, BudgetAmount::new(1, 1, 100), false)
        .unwrap();
    assert_eq!(
        ledger.account(&parent).unwrap().available(),
        BudgetAmount::new(4, 4, 400)
    );
}
