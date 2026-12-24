use super::*;
use rusqlite::Connection;

fn table_names(store: &WorkStore) -> Vec<String> {
    store
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'orch_%' \
                 ORDER BY name",
            )?;
            let names = stmt
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(names)
        })
        .unwrap()
}

fn schema_snapshot(store: &WorkStore) -> Vec<(String, String, String)> {
    store
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT type, name, COALESCE(sql, '') FROM sqlite_master ORDER BY type, name",
            )?;
            let rows = stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .unwrap()
}

#[test]
fn pre_ph03_database_gains_orch_tables_and_keeps_old_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scheduler.sqlite");
    {
        let conn = Connection::open(&path).unwrap();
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
            );
            INSERT INTO schedules VALUES (
                'sched-old','old',1,0,'every',
                '{\"type\":\"every\",\"every_seconds\":60}','ws-1','legacy',NULL,
                'normal','worktree','[]','[]',NULL,NULL,NULL,NULL,NULL,NULL,0,0,1,1
            );
            CREATE TABLE company_departments (
                id TEXT PRIMARY KEY, name TEXT NOT NULL, parent_id TEXT,
                path TEXT NOT NULL, enabled INTEGER NOT NULL
            );
            INSERT INTO company_departments VALUES ('dept-old','Old',NULL,'/old',1);",
        )
        .unwrap();
    }

    let store = WorkStore::open(&path).unwrap();
    assert_eq!(
        table_names(&store),
        vec![
            "orch_approvals",
            "orch_attention_items",
            "orch_changes",
            "orch_company_runs",
            "orch_company_task_meta",
            "orch_deliveries",
            "orch_dispatches",
            "orch_gates",
            "orch_message_recipients",
            "orch_messages",
            "orch_receipts",
            "orch_runs",
            "orch_tasks",
            "orch_trigger_runs",
            "orch_worker_logs",
            "orch_worker_tokens",
            "orch_workers",
        ]
    );
    let old_schedule = store
        .schedules()
        .get(&windagent_types::ScheduleId::new("sched-old"))
        .unwrap()
        .expect("pre-PH03 schedule survives");
    assert_eq!(old_schedule.name, "old");
    let old_department: String = store
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT name FROM company_departments WHERE id='dept-old'",
                [],
                |row| row.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(old_department, "Old");
    let before = schema_snapshot(&store);
    drop(store);

    // Reopening is idempotent: no schema change and the old row is intact.
    let reopened = WorkStore::open(&path).unwrap();
    assert_eq!(schema_snapshot(&reopened), before);
    assert!(
        reopened
            .schedules()
            .get(&windagent_types::ScheduleId::new("sched-old"))
            .unwrap()
            .is_some()
    );
    // Thirteen orch_* tables from PH01–PH11 (the original nine,
    // orch_changes, orch_worker_tokens and orch_approvals) plus
    // orch_trigger_runs, orch_attention_items, the PH22 company mapping
    // tables and orch_worker_logs. The trigger domain opens its own tables.
    assert_eq!(table_names(&reopened).len(), 17);
}
