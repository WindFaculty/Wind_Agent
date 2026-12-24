//! Schedules and the run queue wired together the way the host wires them.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicI64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::Semaphore;
use windagent_policy_api::PermissionCategory;
use windagent_run::{ClaimedRun, RunExecutor, RunRow, SettleFields};
use windagent_run_api::{PendingApproval, RunIsolation};
use windagent_schedule_api::{Schedule, ScheduleTrigger};
use windagent_types::{SafeU64 as V3SafeU64, ScheduleId, SessionId, WorkspaceId};

use super::*;

const T0: i64 = 1_767_225_600_000; // 2026-01-01T00:00:00Z

struct FakeClock {
    wall: AtomicI64,
    mono: AtomicI64,
}

impl FakeClock {
    fn new(wall: i64) -> Self {
        Self {
            wall: AtomicI64::new(wall),
            mono: AtomicI64::new(0),
        }
    }
    fn advance_wall(&self, ms: i64) {
        self.wall.fetch_add(ms, AtomicOrdering::SeqCst);
    }
    fn advance_mono(&self, ms: i64) {
        self.mono.fetch_add(ms, AtomicOrdering::SeqCst);
    }
}

impl Clock for FakeClock {
    fn wall_ms(&self) -> i64 {
        self.wall.load(AtomicOrdering::SeqCst)
    }
    fn mono_ms(&self) -> i64 {
        self.mono.load(AtomicOrdering::SeqCst)
    }
}

#[derive(Clone, Default)]
struct FakeExecutor {
    events: Arc<Mutex<Vec<String>>>,
    starts: Arc<Mutex<Vec<RunId>>>,
    /// Each permit lets one attempt vanish without a result.
    vanish: Arc<Vanish>,
}

struct Vanish(Semaphore);

impl Default for Vanish {
    fn default() -> Self {
        Self(Semaphore::new(0))
    }
}

struct TickReport {
    materialized: Vec<RunId>,
    skipped: Vec<ScheduleId>,
}

impl Scheduler {
    /// One pass of the host's pump with only background runs in it.
    fn tick(
        &self,
        cap: u64,
        workspace_busy: &(dyn Fn(&WorkspaceId) -> bool + Sync),
    ) -> Result<TickReport, SchedulerError> {
        let due = self.maintain()?.due;
        while self.has_executor() && self.store.runs().count_runs_in_state(RunState::Running)? < cap
        {
            let Some(claimed) = self.claim_next(workspace_busy)? else {
                break;
            };
            self.spawn_executor(claimed, None);
        }
        Ok(TickReport {
            materialized: due.queued,
            skipped: due.skipped,
        })
    }
}

impl RunExecutor for FakeExecutor {
    fn execute(
        &self,
        claimed: ClaimedRun,
    ) -> Pin<Box<dyn Future<Output = Option<SettleFields>> + Send + 'static>> {
        self.starts.lock().unwrap().push(claimed.run.id.clone());
        self.events
            .lock()
            .unwrap()
            .push(format!("start:{}", claimed.run.id));
        // Stall mode: the attempt stays in flight until the test
        // settles or reclaims it explicitly.
        let vanish = Arc::clone(&self.vanish);
        Box::pin(async move {
            if let Ok(permit) = vanish.0.acquire().await {
                permit.forget();
            }
            None
        })
    }

    fn abandon(
        &self,
        run_id: &RunId,
        _claim_token: &str,
        session_id: Option<&SessionId>,
        worktree_id: Option<&str>,
    ) {
        self.events.lock().unwrap().push(format!(
            "abandon:{run_id}:session={}:wt={}",
            session_id.map_or("-", SessionId::as_str),
            worktree_id.unwrap_or("-")
        ));
    }
}

fn schedule_input(name: &str, workspace: &str, every_seconds: u64) -> Schedule {
    Schedule {
        id: None,
        name: name.to_string(),
        enabled: true,
        paused: false,
        trigger: ScheduleTrigger::Every {
            every_seconds: V3SafeU64::saturating(every_seconds),
        },
        workspace_id: workspace.into(),
        prompt: "do the work".to_string(),
        model_ref: None,
        mode: Default::default(),
        isolation: RunIsolation::Worktree,
        delegate_agents: Vec::new(),
        mcp_servers: Vec::new(),
        per_run_max_turns: None,
        per_run_max_tokens: None,
        per_run_timeout_secs: None,
        next_run_at_ms: None,
        last_run_at_ms: None,
        last_outcome: None,
        run_count: V3SafeU64::saturating(0),
        skipped_count: V3SafeU64::saturating(0),
        created_at_ms: V3SafeU64::saturating(0),
        updated_at_ms: V3SafeU64::saturating(0),
        warnings: Vec::new(),
        employee_id: None,
        task_kinds: vec![windagent_company_api::TaskKind::Work],
        policy: Default::default(),
        session_reuse: Default::default(),
    }
}

fn harness(
    wall: i64,
) -> (
    Arc<Scheduler>,
    Arc<FakeClock>,
    tempfile::TempDir,
    std::path::PathBuf,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("schedules.sqlite");
    let clock = Arc::new(FakeClock::new(wall));
    let scheduler = Scheduler::open(
        Arc::new(windagent_host_base::work::WorkStore::open(&path).unwrap()),
        clock.clone(),
        windagent_events::Events::default(),
    )
    .unwrap();
    (scheduler, clock, dir, path)
}

fn runs_of(scheduler: &Scheduler) -> Vec<RunRow> {
    scheduler.list_runs(None, None, None, 200).unwrap()
}

/// Executor futures are created inside the spawned task, so tests
/// must let that task run before asserting start/abandon events.
async fn yield_spawned() {
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
}

async fn wait_for_state(scheduler: &Scheduler, run_id: &RunId, want: RunState) -> RunState {
    let mut state = scheduler.run_row(run_id).unwrap().state;
    for _ in 0..200 {
        if state == want {
            return state;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
        state = scheduler.run_row(run_id).unwrap().state;
    }
    state
}

#[tokio::test]
async fn tick_materializes_due_run_within_sixty_seconds() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    let fake = FakeExecutor::default();
    scheduler.set_executor(Some(Arc::new(fake)));
    let created = scheduler
        .schedules
        .upsert(schedule_input("nightly", "ws-1", 60))
        .unwrap();
    let due = T0 + 60_000;
    assert_eq!(
        created.next_run_at_ms,
        Some(V3SafeU64::saturating(due as u64))
    );
    // A tick 30s after the due slot (tick period <= 30s) creates the run.
    clock.advance_wall(90_000);
    let report = scheduler.tick(6, &|_| false).unwrap();
    assert_eq!(report.materialized.len(), 1);
    let runs = runs_of(&scheduler);
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].due_at_ms, due);
    assert!(runs[0].due_at_ms + 60_000 >= clock.wall_ms());
    assert_eq!(runs[0].state, RunState::Running); // claimed same tick
    let schedule = scheduler.schedules.list(None).unwrap();
    assert_eq!(schedule[0].run_count, V3SafeU64::saturating(1));
    assert_eq!(
        schedule[0].next_run_at_ms,
        Some(V3SafeU64::saturating((due + 60_000) as u64))
    );
}

#[test]
fn materialize_snapshots_schedule_config_at_materialize_time() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    let mut input = schedule_input("snap", "ws-1", 60);
    input.prompt = "version one".to_string();
    let created = scheduler.schedules.upsert(input).unwrap();
    clock.advance_wall(60_000);
    scheduler.tick(6, &|_| false).unwrap();
    // Editing the schedule afterwards must not change the queued run.
    let mut edit = schedule_input("snap", "ws-1", 60);
    edit.id = created.id.clone();
    edit.prompt = "version two".to_string();
    scheduler.schedules.upsert(edit).unwrap();
    let runs = runs_of(&scheduler);
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].prompt, "version one");
    assert_eq!(runs[0].to_detail().prompt, "version one");
    assert_eq!(
        scheduler.schedules.list(None).unwrap()[0].prompt,
        "version two"
    );
}

#[test]
fn claim_next_atomic_single_winner_under_concurrent_claims() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    scheduler
        .schedules
        .upsert(schedule_input("race", "ws-1", 60))
        .unwrap();
    clock.advance_wall(60_000);
    scheduler.tick(6, &|_| false).unwrap(); // materializes queued
    let winners = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let scheduler = Arc::clone(&scheduler);
                scope.spawn(move || {
                    scheduler
                        .claim_next(&|_| false)
                        .unwrap()
                        .map(|claimed| claimed.claim_token)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect::<Vec<_>>()
    });
    let won: Vec<_> = winners.into_iter().flatten().collect();
    assert_eq!(won.len(), 1, "exactly one claim may win");
    assert_eq!(runs_of(&scheduler).len(), 1);
    assert_eq!(runs_of(&scheduler)[0].state, RunState::Running);
}

#[tokio::test]
async fn heartbeat_extends_monotonic_lease_deadline() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    let fake = FakeExecutor::default();
    scheduler.set_executor(Some(Arc::new(fake.clone())));
    scheduler
        .schedules
        .upsert(schedule_input("hb", "ws-1", 60))
        .unwrap();
    clock.advance_wall(60_000);
    scheduler.tick(6, &|_| false).unwrap();
    let run = runs_of(&scheduler)[0].clone();
    let token = run.claim_token.clone().unwrap();
    // Lease is 90s; heartbeat at 80s pushes the deadline to 170s.
    clock.advance_mono(80_000);
    assert!(scheduler.heartbeat(&run.id, &token));
    assert!(!scheduler.heartbeat(&run.id, "wrong-token"));
    fake.vanish.0.add_permits(1);
    yield_spawned().await;
    clock.advance_mono(80_000); // mono 160s < 170s deadline
    scheduler.tick(6, &|_| false).unwrap();
    assert_eq!(scheduler.run_row(&run.id).unwrap().state, RunState::Running);
    yield_spawned().await;
    assert_eq!(fake.starts.lock().unwrap().len(), 1);
    clock.advance_mono(20_000); // mono 180s > deadline: reclaimable
    scheduler.tick(6, &|_| false).unwrap();
    let after = scheduler.run_row(&run.id).unwrap();
    assert_eq!(after.attempt, 2);
    yield_spawned().await;
    assert_eq!(fake.starts.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn stalled_executor_present_in_live_map_never_reclaimed() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    let fake = FakeExecutor::default(); // Stall mode
    scheduler.set_executor(Some(Arc::new(fake.clone())));
    scheduler
        .schedules
        .upsert(schedule_input("stall", "ws-1", 60))
        .unwrap();
    clock.advance_wall(60_000);
    scheduler.tick(6, &|_| false).unwrap();
    // Machine "sleeps": monotonic time leaps far past the lease while
    // the executor task is still present in the live map.
    clock.advance_mono(3_600_000);
    scheduler.tick(6, &|_| false).unwrap();
    let runs = runs_of(&scheduler);
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].state, RunState::Running);
    assert_eq!(runs[0].attempt, 1);
    yield_spawned().await;
    assert_eq!(fake.starts.lock().unwrap().len(), 1, "no double-run");
}

#[tokio::test]
async fn settle_with_stale_claim_token_is_claim_lost() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    let fake = FakeExecutor::default();
    scheduler.set_executor(Some(Arc::new(fake.clone())));
    scheduler
        .schedules
        .upsert(schedule_input("stale", "ws-1", 60))
        .unwrap();
    clock.advance_wall(60_000);
    scheduler.tick(6, &|_| false).unwrap();
    let run = runs_of(&scheduler)[0].clone();
    let stale_token = run.claim_token.clone().unwrap();
    // Executor ends without settling: live entry drops, lease expires,
    // the run is reclaimed and claimed by a new attempt.
    fake.vanish.0.add_permits(1);
    yield_spawned().await;
    clock.advance_mono(91_000);
    scheduler.tick(6, &|_| false).unwrap();
    let reclaimed = scheduler.run_row(&run.id).unwrap();
    assert_eq!(reclaimed.attempt, 2);
    let live_token = reclaimed.claim_token.clone().unwrap();
    assert_ne!(live_token, stale_token);
    // The old attempt's late settle is rejected and changes nothing.
    let err = scheduler
        .settle(
            &run.id,
            &stale_token,
            SettleFields {
                state: RunState::Done,
                stop_reason: Some("late".to_string()),
                ..Default::default()
            },
        )
        .unwrap_err();
    assert!(matches!(err, RunError::ClaimLost { .. }), "{err:?}");
    assert_eq!(scheduler.run_row(&run.id).unwrap().state, RunState::Running);
    // The current attempt settles normally.
    let settled = scheduler
        .settle(
            &run.id,
            &live_token,
            SettleFields {
                state: RunState::Done,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(settled.state, RunState::Done);
}

#[tokio::test]
async fn reclaim_abandons_old_attempt_before_new_start() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    let fake = FakeExecutor::default();
    scheduler.set_executor(Some(Arc::new(fake.clone())));
    scheduler
        .schedules
        .upsert(schedule_input("abandon", "ws-1", 60))
        .unwrap();
    clock.advance_wall(60_000);
    scheduler.tick(6, &|_| false).unwrap();
    let run = runs_of(&scheduler)[0].clone();
    let token = run.claim_token.clone().unwrap();
    assert!(scheduler.record_attempt_session(
        &run.id,
        &token,
        Some(&SessionId::new("sess-old")),
        Some("wt-old"),
    ));
    fake.vanish.0.add_permits(1);
    yield_spawned().await;
    clock.advance_mono(91_000);
    scheduler.tick(6, &|_| false).unwrap();
    yield_spawned().await;
    let events = fake.events.lock().unwrap().clone();
    let abandon_at = events
        .iter()
        .position(|e| e == &format!("abandon:{}:session=sess-old:wt=wt-old", run.id))
        .expect("abandon event with old session/worktree");
    let second_start = events
        .iter()
        .enumerate()
        .filter(|(_, e)| e.starts_with("start:"))
        .nth(1)
        .map(|(index, _)| index)
        .expect("second start");
    assert!(abandon_at < second_start, "events: {events:?}");
}

#[test]
fn overdue_materializes_exactly_one_catch_up_run() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    scheduler
        .schedules
        .upsert(schedule_input("catchup", "ws-1", 60))
        .unwrap();
    // Ten intervals pass with no tick (sleep/quit): exactly one
    // catch-up run, and the next slot lands after now.
    clock.advance_wall(600_000);
    let report = scheduler.tick(6, &|_| false).unwrap();
    assert_eq!(report.materialized.len(), 1);
    let runs = runs_of(&scheduler);
    assert_eq!(runs.len(), 1);
    assert!(runs[0].catch_up);
    let schedule = scheduler.schedules.list(None).unwrap();
    assert!(
        schedule[0]
            .next_run_at_ms
            .is_some_and(|next| next.get() as i64 > clock.wall_ms())
    );
    // A second tick creates nothing new.
    scheduler.tick(6, &|_| false).unwrap();
    assert_eq!(runs_of(&scheduler).len(), 1);
}

#[test]
fn due_while_queued_counts_skipped_without_second_run() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    scheduler
        .schedules
        .upsert(schedule_input("skipq", "ws-1", 60))
        .unwrap();
    clock.advance_wall(60_000);
    scheduler.tick(6, &|_| false).unwrap(); // run 1 queued (no executor)
    clock.advance_wall(60_000); // next slot due while run 1 active
    let report = scheduler.tick(6, &|_| false).unwrap();
    assert_eq!(report.skipped.len(), 1);
    assert_eq!(runs_of(&scheduler).len(), 1);
    assert_eq!(
        scheduler.schedules.list(None).unwrap()[0].skipped_count,
        V3SafeU64::saturating(1)
    );
    // After cancelling run 1, the following slot materializes again.
    let run_id = runs_of(&scheduler)[0].id.clone();
    scheduler.cancel_run(&run_id).unwrap();
    clock.advance_wall(60_000);
    scheduler.tick(6, &|_| false).unwrap();
    assert_eq!(runs_of(&scheduler).len(), 2);
}

#[tokio::test]
async fn due_while_needs_approval_counts_skipped() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    let fake = FakeExecutor::default();
    scheduler.set_executor(Some(Arc::new(fake)));
    scheduler
        .schedules
        .upsert(schedule_input("skipna", "ws-1", 60))
        .unwrap();
    clock.advance_wall(60_000);
    scheduler.tick(6, &|_| false).unwrap();
    let run = runs_of(&scheduler)[0].clone();
    let token = run.claim_token.clone().unwrap();
    scheduler
        .request_approval(
            &run.id,
            &token,
            &PendingApproval {
                category: PermissionCategory::Delete,
                reason: "needs a human".to_string(),
                details: "src/lib.rs".to_string(),
                action_key: "key-1".to_string(),
            },
            &SettleFields::default(),
        )
        .unwrap();
    clock.advance_wall(60_000);
    let report = scheduler.tick(6, &|_| false).unwrap();
    assert_eq!(report.skipped.len(), 1);
    assert_eq!(runs_of(&scheduler).len(), 1);
    assert_eq!(
        scheduler.schedules.list(None).unwrap()[0].skipped_count,
        V3SafeU64::saturating(1)
    );
}

#[tokio::test]
async fn seventh_run_waits_at_global_cap_six_oldest_first() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    let fake = FakeExecutor::default();
    scheduler.set_executor(Some(Arc::new(fake.clone())));
    for index in 0..7 {
        scheduler
            .schedules
            .upsert(schedule_input(&format!("cap-{index}"), "ws-1", 60))
            .unwrap();
    }
    clock.advance_wall(60_000);
    scheduler.tick(6, &|_| false).unwrap();
    let runs = runs_of(&scheduler);
    assert_eq!(runs.len(), 7);
    let running: Vec<_> = runs
        .iter()
        .filter(|run| run.state == RunState::Running)
        .collect();
    let queued: Vec<_> = runs
        .iter()
        .filter(|run| run.state == RunState::Queued)
        .collect();
    assert_eq!(running.len(), 6);
    assert_eq!(queued.len(), 1);
    // All share one queue_order; the tie-break is id, so the queued
    // run is the largest id and every running run sorts before it.
    for run in &running {
        assert!(
            run.id.as_str() < queued[0].id.as_str(),
            "eligible-oldest by (queue_order, id)"
        );
    }
    // When one settles, the seventh starts.
    let token = running[0].claim_token.clone().unwrap();
    let seventh = queued[0].id.clone();
    scheduler
        .settle(
            &running[0].id,
            &token,
            SettleFields {
                state: RunState::Done,
                ..Default::default()
            },
        )
        .unwrap();
    scheduler.tick(6, &|_| false).unwrap();
    assert_eq!(
        scheduler.run_row(&seventh).unwrap().state,
        RunState::Running
    );
    yield_spawned().await;
    assert_eq!(fake.starts.lock().unwrap().len(), 7);
}

#[tokio::test]
async fn blocked_shared_workspace_candidate_does_not_block_later_runs() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    let mut shared_a = schedule_input("shared-a", "ws-1", 60);
    shared_a.isolation = RunIsolation::Shared;
    let mut shared_b = schedule_input("shared-b", "ws-1", 60);
    shared_b.isolation = RunIsolation::Shared;
    let worktree = schedule_input("isolated-c", "ws-1", 60);
    // Materialize in a known queue order: A, then B, then C.
    scheduler.schedules.upsert(shared_a).unwrap();
    clock.advance_wall(60_000);
    scheduler.tick(6, &|_| false).unwrap();
    scheduler.schedules.upsert(shared_b).unwrap();
    clock.advance_wall(60_000);
    scheduler.tick(6, &|_| false).unwrap();
    scheduler.schedules.upsert(worktree).unwrap();
    clock.advance_wall(60_000);
    scheduler.tick(6, &|_| false).unwrap();
    let fake = FakeExecutor::default();
    scheduler.set_executor(Some(Arc::new(fake.clone())));
    scheduler.tick(6, &|_| false).unwrap();
    let runs = runs_of(&scheduler);
    assert_eq!(runs.len(), 3);
    let by_name = |name: &str| {
        runs.iter()
            .find(|run| scheduler.schedules.row(&run.schedule_id).unwrap().name == name)
            .unwrap()
            .clone()
    };
    assert_eq!(by_name("shared-a").state, RunState::Running);
    // B is blocked by A's shared-workspace run...
    assert_eq!(by_name("shared-b").state, RunState::Queued);
    // ...but C (worktree) is claimed anyway: no head-of-line block.
    assert_eq!(by_name("isolated-c").state, RunState::Running);
}

#[tokio::test]
async fn crash_recovery_interrupts_running_and_keeps_queued() {
    let (scheduler, clock, _dir, path) = harness(T0);
    scheduler
        .schedules
        .upsert(schedule_input("crash-1", "ws-1", 60))
        .unwrap();
    scheduler
        .schedules
        .upsert(schedule_input("crash-2", "ws-1", 60))
        .unwrap();
    clock.advance_wall(60_000);
    scheduler.tick(6, &|_| false).unwrap(); // two queued
    let fake = FakeExecutor::default();
    scheduler.set_executor(Some(Arc::new(fake)));
    scheduler.tick(1, &|_| false).unwrap(); // one running, one queued
    assert_eq!(
        runs_of(&scheduler)
            .iter()
            .filter(|run| run.state == RunState::Running)
            .count(),
        1
    );
    drop(scheduler);
    let reopened = Scheduler::open(
        Arc::new(windagent_host_base::work::WorkStore::open(&path).unwrap()),
        clock.clone(),
        windagent_events::Events::default(),
    )
    .unwrap();
    let runs = reopened.list_runs(None, None, None, 10).unwrap();
    assert_eq!(runs.len(), 2);
    assert!(runs.iter().any(|run| run.state == RunState::Interrupted));
    assert!(runs.iter().any(|run| run.state == RunState::Queued));
}

#[tokio::test]
async fn wall_clock_jump_does_not_expire_monotonic_lease() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    let fake = FakeExecutor::default();
    scheduler.set_executor(Some(Arc::new(fake.clone())));
    scheduler
        .schedules
        .upsert(schedule_input("jump-1", "ws-1", 3600))
        .unwrap();
    scheduler
        .schedules
        .upsert(schedule_input("jump-2", "ws-2", 3600))
        .unwrap();
    clock.advance_wall(3_600_000);
    scheduler.tick(6, &|_| false).unwrap(); // both due, both claimed
    let before = runs_of(&scheduler);
    assert_eq!(before.len(), 2);
    // Wall clock leaps a day; monotonic time does not move.
    let running_before: Vec<_> = before
        .iter()
        .filter(|run| run.state == RunState::Running)
        .map(|run| run.id.clone())
        .collect();
    clock.advance_wall(86_400_000);
    scheduler.tick(6, &|_| false).unwrap();
    for run_id in &running_before {
        let run = scheduler.run_row(run_id).unwrap();
        assert_eq!(run.state, RunState::Running);
        assert_eq!(run.attempt, 1);
    }
    yield_spawned().await;
    assert_eq!(fake.starts.lock().unwrap().len(), 2, "no re-run after jump");
    // Due rows are re-evaluated against the new wall time: both
    // schedules fired their next slot during the jump day, but each
    // still has an active run, so both count skipped instead of
    // materializing duplicates.
    let schedules = scheduler.schedules.list(None).unwrap();
    assert!(
        schedules
            .iter()
            .all(|s| s.skipped_count >= V3SafeU64::saturating(1))
    );
}

#[test]
fn upsert_rejects_sub_minute_every_and_invalid_cron() {
    let (scheduler, _clock, _dir, _path) = harness(T0);
    let fast = schedule_input("fast", "ws-1", 30);
    assert!(matches!(
        scheduler.schedules.upsert(fast),
        Err(ScheduleError::InvalidParams(_))
    ));
    let mut bad_cron = schedule_input("badcron", "ws-1", 60);
    bad_cron.trigger = ScheduleTrigger::Cron {
        expr: "61 * * * *".to_string(),
        timezone: None,
    };
    assert!(matches!(
        scheduler.schedules.upsert(bad_cron),
        Err(ScheduleError::InvalidParams(_))
    ));
    let mut bad_tz = schedule_input("badtz", "ws-1", 60);
    bad_tz.trigger = ScheduleTrigger::Cron {
        expr: "0 9 * * *".to_string(),
        timezone: Some("Nope/Zone".to_string()),
    };
    assert!(matches!(
        scheduler.schedules.upsert(bad_tz),
        Err(ScheduleError::InvalidParams(_))
    ));
    let mut zero_ceiling = schedule_input("zero", "ws-1", 60);
    zero_ceiling.per_run_max_turns = Some(V3SafeU64::saturating(0));
    assert!(matches!(
        scheduler.schedules.upsert(zero_ceiling),
        Err(ScheduleError::InvalidParams(_))
    ));
}

#[tokio::test]
async fn retry_failed_run_resets_attempt_and_conflicts_on_queued() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    let fake = FakeExecutor::default();
    scheduler.set_executor(Some(Arc::new(fake)));
    scheduler
        .schedules
        .upsert(schedule_input("retry", "ws-1", 60))
        .unwrap();
    clock.advance_wall(60_000);
    scheduler.tick(6, &|_| false).unwrap();
    let run = runs_of(&scheduler)[0].clone();
    assert!(matches!(
        scheduler.retry_run(&run.id),
        Err(RunError::Conflict { .. })
    ));
    let token = run.claim_token.clone().unwrap();
    scheduler
        .settle(
            &run.id,
            &token,
            SettleFields {
                state: RunState::Failed,
                session_id: Some(SessionId::new("sess-1")),
                turns_used: Some(3),
                tokens_used: Some(400),
                error: Some("boom".to_string()),
                changeset_id: Some(windagent_types::ChangeSetId::new("old-change")),
                merge_state: Some(windagent_run_api::MergeState::Conflict),
                worktree_id: Some("old-worktree".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(scheduler.retry_run(&run.id).unwrap(), RunState::Queued);
    let retried = scheduler.run_row(&run.id).unwrap();
    assert_eq!(retried.attempt, 2);
    assert_eq!(retried.session_id, None);
    assert_eq!(retried.turns_used, 0);
    assert_eq!(retried.tokens_used, 0);
    assert_eq!(retried.error, None);
    assert_eq!(retried.changeset_id, None);
    assert_eq!(retried.merge_state, windagent_run_api::MergeState::None);
    assert_eq!(retried.worktree_id, None);
}

#[test]
fn run_now_conflicts_while_active_run_exists() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    let created = scheduler
        .schedules
        .upsert(schedule_input("now", "ws-1", 3600))
        .unwrap();
    let first = scheduler
        .schedules
        .run_now(created.id.as_ref().unwrap())
        .unwrap();
    assert!(matches!(
        scheduler.schedules.run_now(created.id.as_ref().unwrap()),
        Err(ScheduleError::Busy { .. })
    ));
    scheduler.cancel_run(&first).unwrap();
    let second = scheduler
        .schedules
        .run_now(created.id.as_ref().unwrap())
        .unwrap();
    assert_ne!(first, second);
    let _ = clock;
}

fn edit_of(created: &Schedule, name: &str, trigger: ScheduleTrigger) -> Schedule {
    let mut edit = schedule_input(name, "ws-1", 60);
    edit.id = created.id.clone();
    edit.trigger = trigger;
    edit
}

#[test]
fn edit_with_unchanged_every_trigger_preserves_next_run() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    let created = scheduler
        .schedules
        .upsert(schedule_input("phase", "ws-1", 60))
        .unwrap();
    clock.advance_wall(30_000); // halfway to the due slot
    let mut edit = edit_of(
        &created,
        "phase",
        ScheduleTrigger::Every {
            every_seconds: V3SafeU64::saturating(60),
        },
    );
    edit.prompt = "renamed only".to_string();
    let edited = scheduler.schedules.upsert(edit).unwrap();
    assert_eq!(
        edited.next_run_at_ms,
        Some(V3SafeU64::saturating((T0 + 60_000) as u64)),
        "prompt-only edit must not shift the every phase"
    );
}

#[test]
fn edit_with_unchanged_at_trigger_does_not_resurrect_fired_schedule() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    let at_ms = (T0 + 60_000) as u64;
    let mut input = schedule_input("once", "ws-1", 60);
    input.trigger = ScheduleTrigger::At {
        at_ms: V3SafeU64::saturating(at_ms),
    };
    let created = scheduler.schedules.upsert(input).unwrap();
    clock.advance_wall(60_000);
    scheduler.tick(6, &|_| false).unwrap(); // fires, next -> null
    assert_eq!(runs_of(&scheduler).len(), 1);
    let mut edit = edit_of(
        &created,
        "once",
        ScheduleTrigger::At {
            at_ms: V3SafeU64::saturating(at_ms),
        },
    );
    edit.prompt = "edited after firing".to_string();
    let edited = scheduler.schedules.upsert(edit).unwrap();
    assert_eq!(edited.next_run_at_ms, None, "fired at must stay fired");
    clock.advance_wall(60_000);
    scheduler.tick(6, &|_| false).unwrap();
    assert_eq!(runs_of(&scheduler).len(), 1, "no resurrection run");
}

#[test]
fn edit_with_unchanged_at_trigger_keeps_overdue_slot_pending() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    let at_ms = (T0 + 60_000) as u64;
    let mut input = schedule_input("overdue", "ws-1", 60);
    input.trigger = ScheduleTrigger::At {
        at_ms: V3SafeU64::saturating(at_ms),
    };
    let created = scheduler.schedules.upsert(input).unwrap();
    clock.advance_wall(90_000); // overdue, but no tick yet
    let mut edit = edit_of(
        &created,
        "overdue",
        ScheduleTrigger::At {
            at_ms: V3SafeU64::saturating(at_ms),
        },
    );
    edit.prompt = "edited while overdue".to_string();
    let edited = scheduler.schedules.upsert(edit).unwrap();
    assert_eq!(
        edited.next_run_at_ms,
        Some(V3SafeU64::saturating(at_ms)),
        "overdue slot stays pending instead of being dropped"
    );
    let report = scheduler.tick(6, &|_| false).unwrap();
    assert_eq!(report.materialized.len(), 1);
    assert_eq!(runs_of(&scheduler).len(), 1);
}

#[test]
fn edit_changing_trigger_recomputes_next_run() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    let created = scheduler
        .schedules
        .upsert(schedule_input("retrigger", "ws-1", 60))
        .unwrap();
    clock.advance_wall(30_000);
    let edit = edit_of(
        &created,
        "retrigger",
        ScheduleTrigger::Every {
            every_seconds: V3SafeU64::saturating(120),
        },
    );
    let edited = scheduler.schedules.upsert(edit).unwrap();
    assert_eq!(
        edited.next_run_at_ms,
        Some(V3SafeU64::saturating((T0 + 30_000 + 120_000) as u64))
    );
}

#[test]
fn cron_schedule_materializes_at_iana_slot() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    let mut input = schedule_input("cron-ict", "ws-1", 60);
    input.trigger = ScheduleTrigger::Cron {
        expr: "0 9 * * *".to_string(),
        timezone: Some("Asia/Ho_Chi_Minh".to_string()),
    };
    let created = scheduler.schedules.upsert(input).unwrap();
    // 09:00 ICT (UTC+7) is 02:00Z.
    let slot = T0 + 2 * 3_600_000;
    assert_eq!(
        created.next_run_at_ms,
        Some(V3SafeU64::saturating(slot as u64))
    );
    clock.advance_wall(2 * 3_600_000);
    let report = scheduler.tick(6, &|_| false).unwrap();
    assert_eq!(report.materialized.len(), 1);
    let runs = runs_of(&scheduler);
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].due_at_ms, slot);
    assert!(!runs[0].catch_up);
    let schedule = scheduler.schedules.list(None).unwrap();
    assert_eq!(
        schedule[0].next_run_at_ms,
        Some(V3SafeU64::saturating((slot + 86_400_000) as u64))
    );
}

#[test]
fn cron_missed_slots_collapse_to_one_catch_up_run() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    let mut input = schedule_input("cron-hourly", "ws-1", 60);
    input.trigger = ScheduleTrigger::Cron {
        expr: "0 * * * *".to_string(),
        timezone: Some("Asia/Ho_Chi_Minh".to_string()),
    };
    scheduler.schedules.upsert(input).unwrap();
    // Five hourly slots pass with no tick: exactly one catch-up.
    clock.advance_wall(5 * 3_600_000 + 1_800_000);
    let report = scheduler.tick(6, &|_| false).unwrap();
    assert_eq!(report.materialized.len(), 1);
    let runs = runs_of(&scheduler);
    assert_eq!(runs.len(), 1);
    assert!(runs[0].catch_up);
    let schedule = scheduler.schedules.list(None).unwrap();
    assert!(
        schedule[0]
            .next_run_at_ms
            .is_some_and(|next| next.get() as i64 > clock.wall_ms()),
        "next slot lands after now: {schedule:?}"
    );
    scheduler.tick(6, &|_| false).unwrap();
    assert_eq!(runs_of(&scheduler).len(), 1);
}

#[test]
fn at_schedule_fires_once_and_next_becomes_null() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    let mut input = schedule_input("at-once", "ws-1", 60);
    input.trigger = ScheduleTrigger::At {
        at_ms: V3SafeU64::saturating((T0 + 60_000) as u64),
    };
    scheduler.schedules.upsert(input).unwrap();
    clock.advance_wall(60_000);
    scheduler.tick(6, &|_| false).unwrap();
    assert_eq!(runs_of(&scheduler).len(), 1);
    let schedule = scheduler.schedules.list(None).unwrap();
    assert_eq!(schedule[0].next_run_at_ms, None);
    // Later ticks never fire it again.
    clock.advance_wall(600_000);
    scheduler.tick(6, &|_| false).unwrap();
    assert_eq!(runs_of(&scheduler).len(), 1);
}

#[tokio::test]
async fn interactive_busy_gates_shared_candidate_but_not_worktree() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    let mut shared = schedule_input("busy-shared", "ws-busy", 60);
    shared.isolation = RunIsolation::Shared;
    scheduler.schedules.upsert(shared).unwrap();
    clock.advance_wall(60_000);
    scheduler.tick(6, &|_| false).unwrap(); // shared queued first
    scheduler
        .schedules
        .upsert(schedule_input("busy-wt", "ws-busy", 60))
        .unwrap();
    clock.advance_wall(60_000);
    scheduler.tick(6, &|_| false).unwrap(); // worktree queued second

    let fake = FakeExecutor::default();
    scheduler.set_executor(Some(Arc::new(fake)));
    // Interactive turn holds ws-busy: the older shared candidate is
    // skipped, the later worktree candidate is still claimed.
    scheduler.tick(6, &|id| id.as_str() == "ws-busy").unwrap();
    let by_name = |name: &str| {
        runs_of(&scheduler)
            .into_iter()
            .find(|run| scheduler.schedules.row(&run.schedule_id).unwrap().name == name)
            .unwrap()
    };
    assert_eq!(by_name("busy-shared").state, RunState::Queued);
    assert_eq!(by_name("busy-wt").state, RunState::Running);
    // Once the interactive turn clears, the shared run claims.
    scheduler.tick(6, &|_| false).unwrap();
    assert_eq!(by_name("busy-shared").state, RunState::Running);
}

#[tokio::test]
async fn cancel_from_needs_approval_clears_pending_approval() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    let fake = FakeExecutor::default();
    scheduler.set_executor(Some(Arc::new(fake)));
    scheduler
        .schedules
        .upsert(schedule_input("needs-ok", "ws-1", 60))
        .unwrap();
    clock.advance_wall(60_000);
    scheduler.tick(6, &|_| false).unwrap();
    let run = runs_of(&scheduler)[0].clone();
    let token = run.claim_token.clone().unwrap();
    scheduler
        .request_approval(
            &run.id,
            &token,
            &PendingApproval {
                category: PermissionCategory::Delete,
                reason: "needs a human".to_string(),
                details: "src/lib.rs".to_string(),
                action_key: "key-1".to_string(),
            },
            &SettleFields::default(),
        )
        .unwrap();
    assert!(
        scheduler
            .run_detail(&run.id)
            .unwrap()
            .pending_approval
            .is_some()
    );
    assert_eq!(scheduler.cancel_run(&run.id).unwrap(), RunState::Cancelled);
    let detail = scheduler.run_detail(&run.id).unwrap();
    assert_eq!(detail.state, RunState::Cancelled);
    assert_eq!(
        detail.pending_approval, None,
        "pending_approval is null outside needs_approval (DES-G5-303)"
    );
}

struct PanicExecutor;

impl RunExecutor for PanicExecutor {
    fn execute(
        &self,
        _claimed: ClaimedRun,
    ) -> Pin<Box<dyn Future<Output = Option<SettleFields>> + Send + 'static>> {
        panic!("executor boom");
    }
}

#[tokio::test]
async fn panicking_executor_settles_failed_instead_of_stranding_claim() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    scheduler.set_executor(Some(Arc::new(PanicExecutor)));
    scheduler
        .schedules
        .upsert(schedule_input("panic", "ws-1", 60))
        .unwrap();
    clock.advance_wall(60_000);
    scheduler.tick(6, &|_| false).unwrap();
    let run = runs_of(&scheduler)[0].clone();
    assert_eq!(
        wait_for_state(&scheduler, &run.id, RunState::Failed).await,
        RunState::Failed,
        "panicked execute() must settle failed, not strand running"
    );
    // The tick path survived the panic: a later schedule still runs.
    scheduler.set_executor(Some(Arc::new(FakeExecutor::default())));
    scheduler
        .schedules
        .upsert(schedule_input("after-panic", "ws-1", 60))
        .unwrap();
    clock.advance_wall(60_000);
    scheduler.tick(6, &|_| false).unwrap();
    let after_panic = scheduler
        .schedules
        .list(None)
        .unwrap()
        .into_iter()
        .find(|s| s.name == "after-panic")
        .unwrap();
    assert!(
        runs_of(&scheduler)
            .iter()
            .any(|run| Some(&run.schedule_id) == after_panic.id.as_ref()),
        "scheduler still materializes after an executor panic"
    );
}

#[tokio::test]
async fn spawn_without_executor_rolls_claim_back_to_queued() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    scheduler
        .schedules
        .upsert(schedule_input("rollback", "ws-1", 60))
        .unwrap();
    clock.advance_wall(60_000);
    scheduler.tick(6, &|_| false).unwrap(); // queued, no executor
    let claimed = scheduler.claim_next(&|_| false).unwrap().unwrap();
    let run_id = claimed.run.id.clone();
    assert_eq!(claimed.run.attempt, 1);
    // Executor slot is empty at spawn time.
    scheduler.spawn_executor(claimed, None);
    assert_eq!(
        wait_for_state(&scheduler, &run_id, RunState::Queued).await,
        RunState::Queued,
        "claim without executor rolls back instead of stranding running"
    );
    assert_eq!(scheduler.run_row(&run_id).unwrap().attempt, 1);
}

#[test]
fn next_eligible_enqueue_ms_matches_claim_next_and_skips_busy_shared() {
    let (scheduler, clock, _dir, _path) = harness(T0);
    let mut shared = schedule_input("shared", "ws-1", 60);
    shared.isolation = RunIsolation::Shared;
    scheduler.schedules.upsert(shared).unwrap();
    clock.advance_wall(60_000);
    scheduler.tick(6, &|_| false).unwrap(); // materialize queued (no executor)
    let runs = runs_of(&scheduler);
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].state, RunState::Queued);
    let expected = runs[0].queue_order_at_ms;
    assert_eq!(
        scheduler.next_eligible_enqueue_ms(&|_| false).unwrap(),
        Some(expected)
    );
    assert_eq!(
        scheduler
            .next_eligible_enqueue_ms(&|workspace| workspace.as_str() == "ws-1")
            .unwrap(),
        None,
        "busy shared workspace is skipped"
    );
    assert!(
        scheduler
            .claim_next(&|workspace| workspace.as_str() == "ws-1")
            .unwrap()
            .is_none()
    );
    let claimed = scheduler.claim_next(&|_| false).unwrap().expect("claim");
    assert_eq!(claimed.run.queue_order_at_ms, expected);
}
