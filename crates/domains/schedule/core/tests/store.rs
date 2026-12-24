//! The schedules on their own database, with a queue that only remembers.

use std::path::Path;
use std::sync::{Arc, Mutex};

use windagent_company_api::TaskKind;
use windagent_db::rusqlite::{self, Connection};
use windagent_db::{Db, DbResult};
use windagent_run_api::{NewRun, RunIsolation};
use windagent_schedule::{MaterializeOutcome, RunNowOutcome, RunSink, ScheduleRow, ScheduleStore};
use windagent_schedule_api::{SchedulePolicy, ScheduleTrigger, SessionReuse};
use windagent_types::{EmployeeId, RunId, RunState, SafeU64, ScheduleId, WorkspaceId};

/// Every run in it stays queued.
#[derive(Default)]
struct Queue(Mutex<Vec<NewRun>>);

impl Queue {
    fn runs(&self) -> Vec<NewRun> {
        self.0.lock().unwrap().clone()
    }
}

impl RunSink for Queue {
    fn active(
        &self,
        _conn: &Connection,
        schedule: &ScheduleId,
    ) -> DbResult<Option<(RunId, RunState)>> {
        let runs = self.runs();
        let run = runs.into_iter().find(|run| run.schedule_id == *schedule);
        Ok(run.map(|run| (run.id, RunState::Queued)))
    }

    fn insert(&self, _conn: &Connection, run: &NewRun) -> DbResult<()> {
        self.0.lock().unwrap().push(run.clone());
        Ok(())
    }

    fn queued(&self, _run: &NewRun) {}

    fn cancel_all(&self, schedule: &ScheduleId) -> Result<(), String> {
        self.0
            .lock()
            .unwrap()
            .retain(|run| run.schedule_id != *schedule);
        Ok(())
    }
}

fn open(path: &Path) -> ScheduleStore {
    ScheduleStore::open(Arc::new(Db::open(path).unwrap())).unwrap()
}

fn open_store() -> (ScheduleStore, Queue, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir.path().join("work.sqlite"));
    (store, Queue::default(), dir)
}

#[test]
fn run_now_refuses_a_missing_schedule_and_a_second_active_run() {
    let (store, queue, _dir) = open_store();
    let schedule = sample_schedule("sched-now");
    let now = |run: &str| {
        store
            .run_now(&schedule.id, RunId::from(run), DAY0, &queue)
            .unwrap()
    };
    assert_eq!(now("run-1"), RunNowOutcome::ScheduleMissing);
    store.insert(&schedule).unwrap();
    assert!(matches!(now("run-2"), RunNowOutcome::Inserted(_)));
    assert_eq!(
        now("run-3"),
        RunNowOutcome::Active(RunId::from("run-2"), RunState::Queued)
    );
    assert_eq!(queue.runs().len(), 1);
}

/// 2026-01-01T00:00:00Z.
const DAY0: i64 = 1_767_225_600_000;

fn sample_schedule(id: &str) -> ScheduleRow {
    ScheduleRow {
        id: ScheduleId::new(id),
        name: "routine".to_string(),
        enabled: true,
        paused: false,
        trigger: ScheduleTrigger::Every {
            every_seconds: SafeU64::new(60),
        },
        workspace_id: WorkspaceId::new("ws-1"),
        prompt: "do the work".to_string(),
        model_ref: None,
        mode: Default::default(),
        isolation: RunIsolation::Worktree,
        delegate_agents: Vec::new(),
        mcp_servers: Vec::new(),
        per_run_max_turns: None,
        per_run_max_tokens: None,
        per_run_timeout_secs: None,
        next_run_at_ms: Some(DAY0),
        last_run_at_ms: None,
        last_outcome: None,
        run_count: 0,
        skipped_count: 0,
        created_at_ms: DAY0,
        updated_at_ms: DAY0,
        employee_id: None,
        task_kinds: vec![TaskKind::Work],
        policy: SchedulePolicy::default(),
        session_reuse: SessionReuse::Fresh,
        runs_today: 0,
        runs_day_key: None,
    }
}

fn materialize(
    store: &ScheduleStore,
    queue: &Queue,
    schedule: &ScheduleRow,
    wall: i64,
) -> MaterializeOutcome {
    store
        .materialize(
            &schedule.id,
            wall,
            RunId::new(format!("run-{}-{wall}", schedule.id.as_str())),
            queue,
            |fresh| Ok((fresh.next_run_at_ms.map(|fired| fired + 60_000), false)),
        )
        .unwrap()
        .unwrap()
}

#[test]
fn schedule_phase4_fields_round_trip() {
    let (store, _queue, _dir) = open_store();
    let mut schedule = sample_schedule("sched-p4");
    schedule.employee_id = Some(EmployeeId::from("eng-1"));
    schedule.task_kinds = vec![TaskKind::Work, TaskKind::Review];
    schedule.policy = SchedulePolicy {
        max_runs_per_day: Some(SafeU64::new(3)),
        cooldown_secs: Some(SafeU64::new(120)),
        expires_at_ms: Some(SafeU64::new(1_900_000_000_000)),
    };
    schedule.session_reuse = SessionReuse::Thread;
    schedule.runs_today = 2;
    schedule.runs_day_key = Some("2026-01-01".to_string());
    store.insert(&schedule).unwrap();
    assert_eq!(store.get(&schedule.id).unwrap(), Some(schedule.clone()));
    let dto = schedule.to_dto();
    assert_eq!(
        dto.employee_id.as_ref().map(|id| id.as_str()),
        Some("eng-1")
    );
    assert_eq!(dto.task_kinds, vec![TaskKind::Work, TaskKind::Review]);
    assert_eq!(dto.policy, schedule.policy);
    assert_eq!(dto.session_reuse, SessionReuse::Thread);
}

#[test]
fn schedule_columns_migrate_pre_phase4_database() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.sqlite");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE schedules (
                id TEXT PRIMARY KEY, name TEXT NOT NULL, enabled INTEGER NOT NULL,
                paused INTEGER NOT NULL, trigger_kind TEXT NOT NULL,
                trigger_params TEXT NOT NULL, workspace_id TEXT NOT NULL,
                prompt TEXT NOT NULL, model_ref TEXT, mode TEXT NOT NULL,
                isolation TEXT NOT NULL, delegate_agents TEXT NOT NULL,
                mcp_servers TEXT NOT NULL, per_run_max_turns INTEGER,
                per_run_max_tokens INTEGER, per_run_timeout_secs INTEGER,
                next_run_at_ms INTEGER, last_run_at_ms INTEGER, last_outcome TEXT,
                run_count INTEGER NOT NULL, skipped_count INTEGER NOT NULL,
                created_at_ms INTEGER NOT NULL, updated_at_ms INTEGER NOT NULL
            );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO schedules VALUES \
             ('sched-old','old',1,0,'every',\
             '{\"type\":\"every\",\"every_seconds\":60}','ws-1','legacy',NULL,\
             'normal','worktree','[]','[]',NULL,NULL,NULL,NULL,NULL,NULL,0,0,1,1)",
            [],
        )
        .unwrap();
    }
    let store = open(&path);
    let migrated = store
        .get(&ScheduleId::new("sched-old"))
        .unwrap()
        .expect("pre-phase4 row survives migration");
    assert_eq!(migrated.employee_id, None);
    assert_eq!(migrated.task_kinds, vec![TaskKind::Work]);
    assert_eq!(migrated.policy, SchedulePolicy::default());
    assert_eq!(migrated.session_reuse, SessionReuse::Fresh);
    assert_eq!(migrated.runs_today, 0);
    assert_eq!(migrated.runs_day_key, None);
}

#[test]
fn materialize_expiry_disables_and_skips() {
    let (store, queue, _dir) = open_store();
    let mut schedule = sample_schedule("sched-exp");
    schedule.policy.expires_at_ms = Some(SafeU64::new(DAY0 as u64));
    store.insert(&schedule).unwrap();
    // expires_at_ms == now counts as expired.
    assert_eq!(
        materialize(&store, &queue, &schedule, DAY0),
        MaterializeOutcome::Skipped
    );
    let stored = store.get(&schedule.id).unwrap().unwrap();
    assert!(!stored.enabled, "expired schedule disables itself");
    assert!(queue.runs().is_empty());
}

#[test]
fn materialize_cooldown_boundary_before_at_after() {
    let (store, queue, _dir) = open_store();
    let mut schedule = sample_schedule("sched-cd");
    schedule.policy.cooldown_secs = Some(SafeU64::new(180));
    schedule.last_run_at_ms = Some(DAY0 - 120_000);
    store.insert(&schedule).unwrap();
    // Before the boundary (last + 180s = DAY0 + 60s): blocked, the
    // slot moves to the cooldown end instead of being lost.
    assert_eq!(
        materialize(&store, &queue, &schedule, DAY0),
        MaterializeOutcome::Skipped
    );
    let stored = store.get(&schedule.id).unwrap().unwrap();
    assert_eq!(stored.next_run_at_ms, Some(DAY0 + 60_000));
    assert!(queue.runs().is_empty());
    // At the boundary exactly: allowed.
    let outcome = materialize(&store, &queue, &stored, DAY0 + 60_000);
    assert!(matches!(outcome, MaterializeOutcome::Materialized(_)));
    // After: a fresh schedule whose cooldown ended long ago runs.
    let mut later = sample_schedule("sched-cd2");
    later.policy.cooldown_secs = Some(SafeU64::new(180));
    later.last_run_at_ms = Some(DAY0 - 3_600_000);
    later.next_run_at_ms = Some(DAY0);
    store.insert(&later).unwrap();
    assert!(matches!(
        materialize(&store, &queue, &later, DAY0),
        MaterializeOutcome::Materialized(_)
    ));
}

#[test]
fn materialize_daily_cap_blocks_and_day_rollover_resets() {
    let (store, queue, _dir) = open_store();
    let mut schedule = sample_schedule("sched-cap");
    schedule.policy.max_runs_per_day = Some(SafeU64::new(2));
    schedule.runs_today = 2;
    schedule.runs_day_key = Some("2026-01-01".to_string());
    store.insert(&schedule).unwrap();
    assert_eq!(
        materialize(&store, &queue, &schedule, DAY0),
        MaterializeOutcome::Skipped
    );
    let stored = store.get(&schedule.id).unwrap().unwrap();
    assert_eq!(stored.next_run_at_ms, Some(DAY0 + 60_000), "cap advances");
    assert_eq!(stored.runs_today, 2);
    assert!(queue.runs().is_empty());
    // Next UTC day: the counter resets and the run materializes,
    // counting as the first run of the new day.
    let next_day = DAY0 + 86_400_000;
    assert!(matches!(
        materialize(&store, &queue, &stored, next_day),
        MaterializeOutcome::Materialized(_)
    ));
    let stored = store.get(&schedule.id).unwrap().unwrap();
    assert_eq!(stored.runs_today, 1);
    assert_eq!(stored.runs_day_key.as_deref(), Some("2026-01-02"));
}

#[test]
fn materialize_allowed_path_still_collapses_catch_up() {
    let (store, queue, _dir) = open_store();
    let schedule = sample_schedule("sched-cu");
    store.insert(&schedule).unwrap();
    // The caller-side advance logic collapses missed slots; the
    // store trusts the computed next slot verbatim on the allowed
    // path (here: an hour of missed minute slots at once).
    let outcome = store
        .materialize(
            &schedule.id,
            DAY0 + 3_600_000,
            RunId::new("run-cu"),
            &queue,
            |fresh| Ok((fresh.next_run_at_ms.map(|fired| fired + 3_600_000), true)),
        )
        .unwrap()
        .unwrap();
    let MaterializeOutcome::Materialized(run) = outcome else {
        panic!("expected materialized, got {outcome:?}");
    };
    assert!(run.catch_up);
    let stored = store.get(&schedule.id).unwrap().unwrap();
    assert_eq!(stored.next_run_at_ms, Some(DAY0 + 3_600_000));
    assert_eq!(stored.last_run_at_ms, Some(DAY0 + 3_600_000));
    assert_eq!(stored.runs_today, 1);
    assert_eq!(stored.runs_day_key.as_deref(), Some("2026-01-01"));
}
