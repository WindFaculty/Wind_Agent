//! The run ledger on its own database, with no schedule domain around it.

use std::sync::Arc;

use windagent_db::{Db, DbOptions};
use windagent_run::{InsertRunOutcome, RunLedger, RunRow, SettleFields};
use windagent_run_api::{MergeState, RunIsolation};
use windagent_session_api::SessionMode;
use windagent_types::{RunId, RunState, ScheduleId, WorkspaceId};

fn ledger() -> (RunLedger, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("dir");
    let db = Db::open_with(dir.path().join("work.sqlite"), DbOptions::default()).expect("db");
    (RunLedger::open(Arc::new(db)).expect("ledger"), dir)
}

fn run(id: &str, schedule: &str, order: i64, isolation: RunIsolation) -> RunRow {
    RunRow {
        id: RunId::from(id),
        schedule_id: ScheduleId::from(schedule),
        workspace_id: WorkspaceId::from("ws"),
        state: RunState::Queued,
        due_at_ms: order,
        catch_up: false,
        session_id: None,
        attempt: 1,
        claim_token: None,
        pending_approval: None,
        preapproved_keys: Vec::new(),
        queue_order_at_ms: order,
        prompt: "việc".to_owned(),
        model_ref: None,
        mode: SessionMode::Normal,
        isolation,
        delegate_agents: Vec::new(),
        mcp_servers: Vec::new(),
        per_run_max_turns: None,
        per_run_max_tokens: None,
        per_run_timeout_secs: None,
        lease_expires_at_ms: None,
        heartbeat_at_ms: None,
        checkpoint_id: None,
        summary_item_id: None,
        worktree_id: None,
        changeset_id: None,
        merge_state: MergeState::None,
        turns_used: 0,
        tokens_used: 0,
        spent_usd: "0".to_owned(),
        stop_reason: None,
        error: None,
        started_at_ms: None,
        finished_at_ms: None,
    }
}

fn eligible(ledger: &RunLedger, closed: &str) -> Vec<String> {
    let rows = ledger
        .eligible_queued(|_, schedule| Ok(schedule.as_str() != closed))
        .expect("eligible");
    rows.iter().map(|row| row.id.as_str().to_owned()).collect()
}

#[test]
fn a_blocked_run_never_blocks_the_ones_behind_it() {
    let (ledger, _dir) = ledger();
    for row in [
        run("a1", "a", 1, RunIsolation::Shared),
        run("a2", "a", 2, RunIsolation::Shared),
        run("b1", "b", 3, RunIsolation::Shared),
        run("c1", "c", 4, RunIsolation::Worktree),
    ] {
        ledger.insert_run(&row).expect("insert");
    }
    assert_eq!(
        eligible(&ledger, ""),
        ["a1", "b1", "c1"],
        "one per schedule"
    );
    assert_eq!(eligible(&ledger, "a"), ["b1", "c1"], "a is switched off");

    assert!(
        ledger
            .claim_run(&RunId::from("a1"), "t", 10, 99)
            .expect("claim")
    );
    assert!(
        !ledger
            .claim_run(&RunId::from("a1"), "u", 10, 99)
            .expect("claim twice")
    );
    assert_eq!(
        eligible(&ledger, ""),
        ["c1"],
        "the shared workspace is taken"
    );
}

#[test]
fn only_the_current_attempt_settles_a_run() {
    let (ledger, _dir) = ledger();
    let id = RunId::from("a1");
    ledger
        .insert_run(&run("a1", "a", 1, RunIsolation::Shared))
        .expect("insert");
    assert!(ledger.claim_run(&id, "t", 10, 99).expect("claim"));
    let done = SettleFields {
        state: RunState::Done,
        ..SettleFields::default()
    };
    assert!(!ledger.settle_run(&id, "stale", &done, 20).expect("stale"));
    assert!(ledger.settle_run(&id, "t", &done, 20).expect("settle"));
    let row = ledger.get_run(&id).expect("get").expect("row");
    assert_eq!((row.state, row.claim_token), (RunState::Done, None));
}

#[test]
fn run_now_asks_the_schedule_owner_and_refuses_a_second_active_run() {
    let (ledger, _dir) = ledger();
    let first = run("a1", "a", 1, RunIsolation::Shared);
    assert_eq!(
        ledger
            .insert_run_now(&first, |_, _| Ok(false))
            .expect("gone"),
        InsertRunOutcome::ScheduleMissing
    );
    assert_eq!(
        ledger
            .insert_run_now(&first, |_, _| Ok(true))
            .expect("first"),
        InsertRunOutcome::Inserted
    );
    let second = run("a2", "a", 2, RunIsolation::Shared);
    assert_eq!(
        ledger
            .insert_run_now(&second, |_, _| Ok(true))
            .expect("second"),
        InsertRunOutcome::Active(Box::new(first))
    );
}

#[test]
fn an_approval_is_used_once_and_only_by_the_attempt_that_holds_the_run() {
    let (ledger, _dir) = ledger();
    let mut row = run("run-budget", "a", 1, RunIsolation::Shared);
    row.preapproved_keys = vec!["budget-key".to_owned(), "perm-key".to_owned()];
    ledger.insert_run(&row).expect("insert");
    assert!(
        ledger
            .claim_run(&row.id, "tok", 1_000, 9_999)
            .expect("claim")
    );

    let used = ["budget-key".to_owned()];
    let consume = |token: &str| {
        ledger
            .consume_preapproved_keys(&row.id, token, &used)
            .expect("consume")
    };
    let keys = || {
        ledger
            .get_run(&row.id)
            .expect("get")
            .expect("row")
            .preapproved_keys
    };
    assert!(!consume("wrong"));
    assert_eq!(keys(), ["budget-key", "perm-key"]);
    assert!(consume("tok"));
    assert_eq!(keys(), ["perm-key"]);
    // A later attempt sees the tool permission but not the budget approval.
    assert!(consume("tok"));
    assert_eq!(keys(), ["perm-key"]);
}
