//! Persistent trigger tables in the scheduler SQLite store (PH20 ·
//! TASK-ORCH-020): definitions, poll state, dedup event log and the marker
//! table that keeps trigger-origin Runs from waking a coordinator LLM.

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use windagent_protocol::v3::{
    GithubPollConfig, OrchTrigger, OrchTriggerState, SafeU64, TriggerId, TriggerKind,
    TriggerTemplate, WebhookConfig, WorkspaceId,
};

use crate::orchestration::store::to_i64;
use crate::scheduler::store::{SchedulerStore, StoreResult};

const TRIGGER_SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS orch_triggers (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('github_poll', 'webhook')),
    enabled INTEGER NOT NULL,
    workspace_id TEXT NOT NULL,
    config_json TEXT NOT NULL,
    template_json TEXT NOT NULL,
    allowed_actors_json TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS orch_trigger_state (
    trigger_id TEXT PRIMARY KEY,
    etag_json TEXT NOT NULL DEFAULT '{}',
    cursor_json TEXT NOT NULL DEFAULT '{}',
    account_login TEXT,
    last_poll_at_ms INTEGER,
    next_poll_at_ms INTEGER,
    backoff_until_ms INTEGER,
    consecutive_failures INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    auth_required INTEGER NOT NULL DEFAULT 0,
    updated_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS orch_trigger_events (
    trigger_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    event_type TEXT NOT NULL,
    actor TEXT,
    status TEXT NOT NULL CHECK (status IN ('claimed', 'created', 'denied', 'rate_limited', 'failed', 'ignored')),
    dedup_key TEXT,
    run_id TEXT,
    task_id TEXT,
    dispatch_id TEXT,
    session_id TEXT,
    detail TEXT,
    created_ms INTEGER NOT NULL,
    PRIMARY KEY (trigger_id, event_id)
);
CREATE UNIQUE INDEX IF NOT EXISTS orch_trigger_events_dedup
    ON orch_trigger_events(dedup_key) WHERE dedup_key IS NOT NULL;
CREATE INDEX IF NOT EXISTS orch_trigger_events_trigger_created
    ON orch_trigger_events(trigger_id, created_ms);
CREATE TABLE IF NOT EXISTS orch_trigger_runs (
    run_id TEXT PRIMARY KEY,
    trigger_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    created_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS orch_attention_items (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL UNIQUE,
    kind TEXT NOT NULL,
    workspace_id TEXT NOT NULL,
    trigger_id TEXT NOT NULL,
    trigger_name TEXT NOT NULL,
    trigger_kind TEXT NOT NULL,
    event_id TEXT NOT NULL,
    event_type TEXT NOT NULL,
    repo TEXT NOT NULL,
    pr_number INTEGER,
    check_id TEXT,
    event_title TEXT NOT NULL,
    outcome TEXT NOT NULL CHECK (outcome IN ('succeeded', 'failed')),
    summary TEXT NOT NULL,
    changeset_id TEXT,
    worktree_id TEXT,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL,
    dismissed_ms INTEGER
);
CREATE INDEX IF NOT EXISTS orch_attention_items_created
    ON orch_attention_items(created_ms DESC, id DESC);
";

pub(crate) fn ensure_schema(conn: &Connection) -> StoreResult<()> {
    conn.execute_batch(TRIGGER_SCHEMA_SQL)?;
    Ok(())
}

#[derive(Debug, Serialize, Deserialize)]
struct StoredConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    github_poll: Option<GithubPollConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    webhook: Option<WebhookConfig>,
}

fn kind_str(kind: TriggerKind) -> &'static str {
    match kind {
        TriggerKind::GithubPoll => "github_poll",
        TriggerKind::Webhook => "webhook",
    }
}

fn parse_kind(raw: &str) -> rusqlite::Result<TriggerKind> {
    match raw {
        "github_poll" => Ok(TriggerKind::GithubPoll),
        "webhook" => Ok(TriggerKind::Webhook),
        other => Err(rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            format!("unknown trigger kind {other}").into(),
        )),
    }
}

fn trigger_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<OrchTrigger> {
    let id: String = row.get("id")?;
    let kind_raw: String = row.get("kind")?;
    let kind = parse_kind(&kind_raw)?;
    let config_json: String = row.get("config_json")?;
    let template_json: String = row.get("template_json")?;
    let actors_json: String = row.get("allowed_actors_json")?;
    let config: StoredConfig = serde_json::from_str(&config_json).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })?;
    let template: TriggerTemplate = serde_json::from_str(&template_json).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })?;
    let allowed_actors: Vec<String> = serde_json::from_str(&actors_json).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })?;
    Ok(OrchTrigger {
        id: TriggerId::from(id),
        name: row.get("name")?,
        enabled: row.get::<_, i64>("enabled")? != 0,
        kind,
        workspace_id: WorkspaceId::from(row.get::<_, String>("workspace_id")?),
        github_poll: config.github_poll,
        webhook: config.webhook,
        template,
        allowed_actors,
        has_secret: false,
        created_ms: SafeU64::saturating(
            u64::try_from(row.get::<_, i64>("created_ms")?).unwrap_or(0),
        ),
        updated_ms: SafeU64::saturating(
            u64::try_from(row.get::<_, i64>("updated_ms")?).unwrap_or(0),
        ),
    })
}

const TRIGGER_COLUMNS: &str = "id, name, kind, enabled, workspace_id, config_json, template_json, allowed_actors_json, \
     created_ms, updated_ms";
pub(crate) fn insert_trigger(conn: &Connection, trigger: &OrchTrigger) -> StoreResult<()> {
    let config = StoredConfig {
        github_poll: trigger.github_poll.clone(),
        webhook: trigger.webhook.clone(),
    };
    conn.execute(
        "INSERT INTO orch_triggers (id, name, kind, enabled, workspace_id, config_json, \
         template_json, allowed_actors_json, created_ms, updated_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            trigger.id.as_str(),
            trigger.name.as_str(),
            kind_str(trigger.kind),
            i64::from(trigger.enabled),
            trigger.workspace_id.as_str(),
            serde_json::to_string(&config)?,
            serde_json::to_string(&trigger.template)?,
            serde_json::to_string(&trigger.allowed_actors)?,
            to_i64(trigger.created_ms),
            to_i64(trigger.updated_ms),
        ],
    )?;
    Ok(())
}

pub(crate) fn update_trigger(conn: &Connection, trigger: &OrchTrigger) -> StoreResult<()> {
    let config = StoredConfig {
        github_poll: trigger.github_poll.clone(),
        webhook: trigger.webhook.clone(),
    };
    conn.execute(
        "UPDATE orch_triggers SET name=?2, kind=?3, enabled=?4, workspace_id=?5, config_json=?6, \
         template_json=?7, allowed_actors_json=?8, updated_ms=?9 WHERE id=?1",
        params![
            trigger.id.as_str(),
            trigger.name.as_str(),
            kind_str(trigger.kind),
            i64::from(trigger.enabled),
            trigger.workspace_id.as_str(),
            serde_json::to_string(&config)?,
            serde_json::to_string(&trigger.template)?,
            serde_json::to_string(&trigger.allowed_actors)?,
            to_i64(trigger.updated_ms),
        ],
    )?;
    Ok(())
}

pub(crate) fn get_trigger(conn: &Connection, id: &TriggerId) -> StoreResult<Option<OrchTrigger>> {
    Ok(conn
        .query_row(
            &format!("SELECT {TRIGGER_COLUMNS} FROM orch_triggers WHERE id=?1"),
            params![id.as_str()],
            trigger_from_row,
        )
        .optional()?)
}

pub(crate) fn get_trigger_workspace(
    conn: &Connection,
    id: &TriggerId,
) -> StoreResult<Option<WorkspaceId>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT workspace_id FROM orch_triggers WHERE id=?1",
            params![id.as_str()],
            |row| row.get(0),
        )
        .optional()?;
    Ok(raw.map(WorkspaceId::from))
}

pub(crate) fn list_triggers(conn: &Connection) -> StoreResult<Vec<OrchTrigger>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {TRIGGER_COLUMNS} FROM orch_triggers ORDER BY created_ms, id"
    ))?;
    let rows = stmt.query_map([], trigger_from_row)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

pub(crate) fn delete_trigger(conn: &Connection, id: &TriggerId) -> StoreResult<bool> {
    let removed = conn.execute(
        "DELETE FROM orch_triggers WHERE id=?1",
        params![id.as_str()],
    )?;
    conn.execute(
        "DELETE FROM orch_trigger_state WHERE trigger_id=?1",
        params![id.as_str()],
    )?;
    conn.execute(
        "DELETE FROM orch_trigger_runs WHERE trigger_id=?1",
        params![id.as_str()],
    )?;
    Ok(removed == 1)
}

// -- poll state --------------------------------------------------------------

#[derive(Debug, Clone)]
pub(crate) struct TriggerStateRow {
    pub trigger_id: TriggerId,
    pub etag_json: String,
    pub cursor_json: String,
    pub account_login: Option<String>,
    pub last_poll_at_ms: Option<i64>,
    pub next_poll_at_ms: Option<i64>,
    pub backoff_until_ms: Option<i64>,
    pub consecutive_failures: i64,
    pub last_error: Option<String>,
    pub auth_required: bool,
    pub updated_ms: i64,
}

impl TriggerStateRow {
    fn default_for(trigger_id: &TriggerId, now_ms: i64) -> Self {
        Self {
            trigger_id: trigger_id.clone(),
            etag_json: "{}".to_string(),
            cursor_json: "{}".to_string(),
            account_login: None,
            last_poll_at_ms: None,
            next_poll_at_ms: Some(now_ms),
            backoff_until_ms: None,
            consecutive_failures: 0,
            last_error: None,
            auth_required: false,
            updated_ms: now_ms,
        }
    }

    pub(crate) fn to_dto(&self) -> OrchTriggerState {
        let opt = |value: Option<i64>| {
            value.map(|v| SafeU64::saturating(u64::try_from(v.max(0)).unwrap_or(0)))
        };
        OrchTriggerState {
            trigger_id: self.trigger_id.clone(),
            etag: (self.etag_json != "{}" && !self.etag_json.is_empty())
                .then(|| self.etag_json.clone()),
            cursor: (self.cursor_json != "{}" && !self.cursor_json.is_empty())
                .then(|| self.cursor_json.clone()),
            last_poll_at_ms: opt(self.last_poll_at_ms),
            next_poll_at_ms: opt(self.next_poll_at_ms),
            runs_created: None,
            backoff_until_ms: opt(self.backoff_until_ms),
            consecutive_failures: u32::try_from(self.consecutive_failures.max(0)).unwrap_or(0),
            last_error: self.last_error.clone(),
            auth_required: self.auth_required,
        }
    }
}

fn state_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TriggerStateRow> {
    Ok(TriggerStateRow {
        trigger_id: TriggerId::from(row.get::<_, String>("trigger_id")?),
        etag_json: row.get("etag_json")?,
        cursor_json: row.get("cursor_json")?,
        account_login: row.get("account_login")?,
        last_poll_at_ms: row.get("last_poll_at_ms")?,
        next_poll_at_ms: row.get("next_poll_at_ms")?,
        backoff_until_ms: row.get("backoff_until_ms")?,
        consecutive_failures: row.get("consecutive_failures")?,
        last_error: row.get("last_error")?,
        auth_required: row.get::<_, i64>("auth_required")? != 0,
        updated_ms: row.get("updated_ms")?,
    })
}

pub(crate) fn ensure_state(
    conn: &Connection,
    trigger_id: &TriggerId,
    now_ms: i64,
) -> StoreResult<()> {
    conn.execute(
        "INSERT OR IGNORE INTO orch_trigger_state \
         (trigger_id, etag_json, cursor_json, next_poll_at_ms, updated_ms) \
         VALUES (?1, '{}', '{}', ?2, ?2)",
        params![trigger_id.as_str(), now_ms],
    )?;
    Ok(())
}

pub(crate) fn get_state(
    conn: &Connection,
    trigger_id: &TriggerId,
) -> StoreResult<Option<TriggerStateRow>> {
    Ok(conn
        .query_row(
            "SELECT trigger_id, etag_json, cursor_json, account_login, last_poll_at_ms, \
             next_poll_at_ms, backoff_until_ms, consecutive_failures, last_error, auth_required, \
             updated_ms FROM orch_trigger_state WHERE trigger_id=?1",
            params![trigger_id.as_str()],
            state_from_row,
        )
        .optional()?)
}

pub(crate) fn save_state(conn: &Connection, state: &TriggerStateRow) -> StoreResult<()> {
    conn.execute(
        "INSERT INTO orch_trigger_state (trigger_id, etag_json, cursor_json, account_login, \
         last_poll_at_ms, next_poll_at_ms, backoff_until_ms, consecutive_failures, last_error, \
         auth_required, updated_ms) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11) \
         ON CONFLICT(trigger_id) DO UPDATE SET etag_json=excluded.etag_json, \
         cursor_json=excluded.cursor_json, account_login=excluded.account_login, \
         last_poll_at_ms=excluded.last_poll_at_ms, next_poll_at_ms=excluded.next_poll_at_ms, \
         backoff_until_ms=excluded.backoff_until_ms, \
         consecutive_failures=excluded.consecutive_failures, last_error=excluded.last_error, \
         auth_required=excluded.auth_required, updated_ms=excluded.updated_ms",
        params![
            state.trigger_id.as_str(),
            state.etag_json,
            state.cursor_json,
            state.account_login,
            state.last_poll_at_ms,
            state.next_poll_at_ms,
            state.backoff_until_ms,
            state.consecutive_failures,
            state.last_error,
            i64::from(state.auth_required),
            state.updated_ms,
        ],
    )?;
    Ok(())
}

pub(crate) fn load_state_or_default(
    conn: &Connection,
    trigger_id: &TriggerId,
    now_ms: i64,
) -> StoreResult<TriggerStateRow> {
    Ok(get_state(conn, trigger_id)?
        .unwrap_or_else(|| TriggerStateRow::default_for(trigger_id, now_ms)))
}

// -- events ------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(crate) struct TriggerEventRow {
    pub trigger_id: TriggerId,
    pub event_id: String,
    pub kind: String,
    pub event_type: String,
    pub actor: Option<String>,
    pub status: String,
    pub dedup_key: Option<String>,
    pub run_id: Option<String>,
    pub task_id: Option<String>,
    pub dispatch_id: Option<String>,
    pub session_id: Option<String>,
    pub detail: Option<String>,
    pub created_ms: i64,
}

const EVENT_COLUMNS: &str = "trigger_id, event_id, kind, event_type, actor, status, dedup_key, \
    run_id, task_id, dispatch_id, session_id, detail, created_ms";

fn event_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TriggerEventRow> {
    Ok(TriggerEventRow {
        trigger_id: TriggerId::from(row.get::<_, String>("trigger_id")?),
        event_id: row.get("event_id")?,
        kind: row.get("kind")?,
        event_type: row.get("event_type")?,
        actor: row.get("actor")?,
        status: row.get("status")?,
        dedup_key: row.get("dedup_key")?,
        run_id: row.get("run_id")?,
        task_id: row.get("task_id")?,
        dispatch_id: row.get("dispatch_id")?,
        session_id: row.get("session_id")?,
        detail: row.get("detail")?,
        created_ms: row.get("created_ms")?,
    })
}

pub(crate) fn find_event(
    conn: &Connection,
    trigger_id: &TriggerId,
    event_id: &str,
) -> StoreResult<Option<TriggerEventRow>> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT {EVENT_COLUMNS} FROM orch_trigger_events WHERE trigger_id=?1 AND event_id=?2"
            ),
            params![trigger_id.as_str(), event_id],
            event_from_row,
        )
        .optional()?)
}

pub(crate) fn find_event_by_dedup(
    conn: &Connection,
    dedup_key: &str,
) -> StoreResult<Option<TriggerEventRow>> {
    Ok(conn
        .query_row(
            &format!("SELECT {EVENT_COLUMNS} FROM orch_trigger_events WHERE dedup_key=?1"),
            params![dedup_key],
            event_from_row,
        )
        .optional()?)
}

pub(crate) fn insert_event(conn: &Connection, row: &TriggerEventRow) -> StoreResult<()> {
    conn.execute(
        "INSERT INTO orch_trigger_events (trigger_id, event_id, kind, event_type, actor, status, \
         dedup_key, run_id, task_id, dispatch_id, session_id, detail, created_ms) \
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
        params![
            row.trigger_id.as_str(),
            row.event_id,
            row.kind,
            row.event_type,
            row.actor,
            row.status,
            row.dedup_key,
            row.run_id,
            row.task_id,
            row.dispatch_id,
            row.session_id,
            row.detail,
            row.created_ms,
        ],
    )?;
    Ok(())
}

pub(crate) fn mark_event_created(
    conn: &Connection,
    trigger_id: &TriggerId,
    event_id: &str,
    run_id: &str,
    task_id: &str,
    dispatch_id: &str,
    session_id: &str,
) -> StoreResult<()> {
    conn.execute(
        "UPDATE orch_trigger_events SET status='created', run_id=?3, task_id=?4, \
         dispatch_id=?5, session_id=?6 WHERE trigger_id=?1 AND event_id=?2",
        params![
            trigger_id.as_str(),
            event_id,
            run_id,
            task_id,
            dispatch_id,
            session_id
        ],
    )?;
    Ok(())
}

pub(crate) fn mark_event_failed(
    conn: &Connection,
    trigger_id: &TriggerId,
    event_id: &str,
    detail: &str,
) -> StoreResult<()> {
    conn.execute(
        "UPDATE orch_trigger_events SET status='failed', dedup_key=NULL, detail=?3 \
         WHERE trigger_id=?1 AND event_id=?2",
        params![trigger_id.as_str(), event_id, detail],
    )?;
    Ok(())
}

pub(crate) fn count_created_since(
    conn: &Connection,
    trigger_id: &TriggerId,
    since_ms: i64,
) -> StoreResult<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM orch_trigger_events \
         WHERE trigger_id=?1 AND status='created' AND created_ms>=?2",
        params![trigger_id.as_str(), since_ms],
        |row| row.get(0),
    )?)
}

pub(crate) fn count_trigger_runs(conn: &Connection, trigger_id: &TriggerId) -> StoreResult<u64> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM orch_trigger_runs WHERE trigger_id=?1",
        params![trigger_id.as_str()],
        |row| row.get(0),
    )?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

pub(crate) fn last_created_ms(
    conn: &Connection,
    trigger_id: &TriggerId,
) -> StoreResult<Option<i64>> {
    Ok(conn.query_row(
        "SELECT MAX(created_ms) FROM orch_trigger_events \
         WHERE trigger_id=?1 AND status='created'",
        params![trigger_id.as_str()],
        |row| row.get(0),
    )?)
}

// -- trigger-origin run marker ----------------------------------------------

pub(crate) fn mark_trigger_run(
    conn: &Connection,
    run_id: &str,
    trigger_id: &TriggerId,
    event_id: &str,
    now_ms: i64,
) -> StoreResult<()> {
    conn.execute(
        "INSERT OR REPLACE INTO orch_trigger_runs (run_id, trigger_id, event_id, created_ms) \
         VALUES (?1, ?2, ?3, ?4)",
        params![run_id, trigger_id.as_str(), event_id, now_ms],
    )?;
    Ok(())
}

pub(crate) fn is_trigger_run(conn: &Connection, run_id: &str) -> StoreResult<bool> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM orch_trigger_runs WHERE run_id=?1",
            params![run_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

pub(crate) fn store_is_trigger_run(store: &SchedulerStore, run_id: &str) -> StoreResult<bool> {
    store.with_conn(|conn| is_trigger_run(conn, run_id))
}

/// Recent GitHub trigger events for the read-only Look around snapshot
/// (PH21): newest first, bounded by `since_ms` and `limit`, skipping denied,
/// failed and ignored rows. Reads only the PH20 cache; never polls GitHub.
pub(crate) fn recent_events(
    conn: &Connection,
    since_ms: i64,
    limit: usize,
) -> StoreResult<Vec<TriggerEventRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {EVENT_COLUMNS} FROM orch_trigger_events \
         WHERE created_ms >= ?1 AND status IN ('claimed', 'created', 'rate_limited') \
         ORDER BY created_ms DESC, event_id DESC LIMIT ?2"
    ))?;
    let rows = stmt.query_map(
        params![since_ms, i64::try_from(limit).unwrap_or(20)],
        event_from_row,
    )?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

#[cfg(test)]
#[allow(dead_code)]
pub(crate) fn list_event_rows(
    conn: &Connection,
    trigger_id: &TriggerId,
) -> StoreResult<Vec<TriggerEventRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {EVENT_COLUMNS} FROM orch_trigger_events WHERE trigger_id=?1 ORDER BY created_ms, event_id"
    ))?;
    let rows = stmt.query_map(params![trigger_id.as_str()], event_from_row)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}
