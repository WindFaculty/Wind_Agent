//! Upkeep reports and the time of the next upkeep, in the domain's own
//! database.

use std::path::Path;

use windagent_clock::cron::next_due_ms;
use windagent_db::rusqlite::{self, OptionalExtension, params};
use windagent_db::{Db, DbError, Migration};
use windagent_memory_api::{
    MemoryScope, MemoryUpkeepReport, MemoryUpkeepSettings, MemoryUpkeepStatus,
};
use windagent_types::{ErrorCode, ModelRef, SafeU64, WorkspaceId};

const MAX_REPORTS: usize = 50;
const ONE_DAY_MS: i64 = 86_400_000;

const MIGRATIONS: &[Migration] = &[Migration::sql(
    1,
    "
CREATE TABLE memory_upkeep_reports (
    id TEXT PRIMARY KEY,
    created_ms INTEGER NOT NULL,
    scope TEXT NOT NULL,
    workspace_id TEXT,
    model_ref TEXT,
    status TEXT NOT NULL,
    summary TEXT NOT NULL,
    batch_id TEXT,
    diff_json TEXT NOT NULL,
    skipped_json TEXT NOT NULL,
    undone INTEGER NOT NULL
);
CREATE INDEX memory_upkeep_reports_created ON memory_upkeep_reports(created_ms DESC);
CREATE TABLE memory_upkeep_schedule (
    only INTEGER PRIMARY KEY CHECK (only = 1),
    next_run_ms INTEGER,
    last_run_ms INTEGER,
    last_error TEXT
);
INSERT INTO memory_upkeep_schedule (only) VALUES (1);
",
)];

/// One page of upkeep reports, newest first.
#[derive(Debug, Clone, PartialEq)]
pub struct UpkeepReportPage {
    pub items: Vec<MemoryUpkeepReport>,
    /// Pass it back to read the next page; `None` on the last one.
    pub next_cursor: Option<String>,
}

pub(crate) struct Reports(Db);

impl Reports {
    pub(crate) fn open(path: &Path) -> Result<Self, DbError> {
        let db = Db::open(path)?;
        db.migrate("memory", MIGRATIONS)?;
        Ok(Self(db))
    }

    /// Keeps the newest [`MAX_REPORTS`].
    pub(crate) fn add(&self, report: &MemoryUpkeepReport) -> Result<(), ErrorCode> {
        let model = report
            .model_ref
            .as_ref()
            .and_then(|model| serde_json::to_string(model).ok());
        let diff = serde_json::to_string(&report.diff).unwrap_or_else(|_| "[]".into());
        let skipped = serde_json::to_string(&report.skipped).unwrap_or_else(|_| "[]".into());
        self.0
            .immediate(|tx| {
                tx.execute(
                    "INSERT OR REPLACE INTO memory_upkeep_reports \
                     (id, created_ms, scope, workspace_id, model_ref, status, summary, batch_id, \
                      diff_json, skipped_json, undone) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                    params![
                        report.id,
                        i64::try_from(report.created_ms.get()).unwrap_or(i64::MAX),
                        scope_text(report.scope),
                        report.workspace_id.as_ref().map(WorkspaceId::as_str),
                        model,
                        status_text(report.status),
                        report.summary,
                        report.batch_id,
                        diff,
                        skipped,
                        report.undone,
                    ],
                )?;
                tx.execute(
                    "DELETE FROM memory_upkeep_reports WHERE id NOT IN \
                     (SELECT id FROM memory_upkeep_reports \
                      ORDER BY created_ms DESC, rowid DESC LIMIT ?1)",
                    [MAX_REPORTS as i64],
                )?;
                Ok(())
            })
            .map_err(|_| ErrorCode::Internal)
    }

    /// `cursor` is the `next_cursor` of the page before; one that cannot be
    /// read is `InvalidParams`.
    pub(crate) fn page(
        &self,
        scope: Option<MemoryScope>,
        workspace: Option<&WorkspaceId>,
        cursor: Option<&str>,
        limit: u64,
    ) -> Result<UpkeepReportPage, ErrorCode> {
        let limit = limit.clamp(1, MAX_REPORTS as u64) as usize;
        let (before_ms, before_row) = match cursor {
            None => (None, None),
            Some(text) => {
                let (ms, row) = text
                    .split_once(':')
                    .and_then(|(ms, row)| Some((ms.parse::<i64>().ok()?, row.parse::<i64>().ok()?)))
                    .filter(|(_, row)| *row > 0)
                    .ok_or(ErrorCode::InvalidParams)?;
                (Some(ms), Some(row))
            }
        };
        self.0
            .read(|conn| {
                let mut statement = conn.prepare(
                    "SELECT id, created_ms, scope, workspace_id, model_ref, status, summary, \
                     batch_id, diff_json, skipped_json, undone, rowid \
                     FROM memory_upkeep_reports \
                     WHERE (?1 IS NULL OR scope=?1) AND (?2 IS NULL OR workspace_id=?2) \
                       AND (?3 IS NULL OR created_ms < ?3 OR (created_ms = ?3 AND rowid < ?4)) \
                     ORDER BY created_ms DESC, rowid DESC LIMIT ?5",
                )?;
                let rows = statement.query_map(
                    params![
                        scope.map(scope_text),
                        workspace.map(WorkspaceId::as_str),
                        before_ms,
                        before_row,
                        limit as i64 + 1
                    ],
                    |row| Ok((row.get::<_, i64>(11)?, report_from_row(row)?)),
                )?;
                let mut rows = rows.collect::<Result<Vec<_>, _>>()?;
                let more = rows.len() > limit;
                rows.truncate(limit);
                let next_cursor = rows
                    .last()
                    .filter(|_| more)
                    .map(|(row, report)| format!("{}:{row}", report.created_ms.get()));
                Ok(UpkeepReportPage {
                    items: rows.into_iter().map(|(_, report)| report).collect(),
                    next_cursor,
                })
            })
            .map_err(|_| ErrorCode::Internal)
    }

    pub(crate) fn mark_undone(
        &self,
        scope: MemoryScope,
        workspace: Option<&WorkspaceId>,
        batch_id: &str,
    ) -> Result<(), DbError> {
        self.0.immediate(|tx| {
            tx.execute(
                "UPDATE memory_upkeep_reports SET undone=1 \
                 WHERE batch_id=?1 AND scope=?2 AND workspace_id IS ?3",
                params![
                    batch_id,
                    scope_text(scope),
                    workspace.map(WorkspaceId::as_str)
                ],
            )?;
            Ok(())
        })
    }

    /// The upkeep's time has come. The first look only sets the next time.
    pub(crate) fn is_due(&self, settings: &MemoryUpkeepSettings, now_ms: i64) -> bool {
        self.0
            .immediate(|tx| {
                if let Some(next) = next_run(tx)? {
                    return Ok(next <= now_ms);
                }
                set_next_run(tx, settings, now_ms)?;
                Ok(false)
            })
            .unwrap_or(false)
    }

    /// Takes a time that has come by moving on to the next one.
    pub(crate) fn take_due(&self, settings: &MemoryUpkeepSettings, now_ms: i64) -> bool {
        self.0
            .immediate(|tx| {
                if next_run(tx)?.is_none_or(|next| next > now_ms) {
                    return Ok(false);
                }
                set_next_run(tx, settings, now_ms)?;
                Ok(true)
            })
            .unwrap_or(false)
    }

    pub(crate) fn last_run_ms(&self) -> Option<i64> {
        self.0
            .read(|conn| {
                Ok(conn.query_row(
                    "SELECT last_run_ms FROM memory_upkeep_schedule",
                    [],
                    |row| row.get(0),
                )?)
            })
            .ok()
            .flatten()
    }

    pub(crate) fn record_run(&self, started_ms: i64, error: Option<&str>) {
        let _ = self.0.immediate(|tx| {
            tx.execute(
                "UPDATE memory_upkeep_schedule SET last_run_ms=?1, last_error=?2",
                params![started_ms, error],
            )?;
            Ok(())
        });
    }
}

fn next_run(conn: &rusqlite::Connection) -> Result<Option<i64>, DbError> {
    Ok(conn
        .query_row(
            "SELECT next_run_ms FROM memory_upkeep_schedule",
            [],
            |row| row.get(0),
        )
        .optional()?
        .flatten())
}

fn set_next_run(
    conn: &rusqlite::Connection,
    settings: &MemoryUpkeepSettings,
    now_ms: i64,
) -> Result<(), DbError> {
    let next = next_due_ms(&settings.schedule, settings.timezone.as_deref(), now_ms)
        .unwrap_or_else(|| now_ms.saturating_add(ONE_DAY_MS));
    conn.execute("UPDATE memory_upkeep_schedule SET next_run_ms=?1", [next])?;
    Ok(())
}

pub(crate) fn scope_text(scope: MemoryScope) -> &'static str {
    match scope {
        MemoryScope::User => "user",
        MemoryScope::Workspace => "workspace",
    }
}

pub(crate) fn status_text(status: MemoryUpkeepStatus) -> &'static str {
    match status {
        MemoryUpkeepStatus::Applied => "applied",
        MemoryUpkeepStatus::NoChanges => "no_changes",
        MemoryUpkeepStatus::Skipped => "skipped",
        MemoryUpkeepStatus::InvalidOutput => "invalid_output",
        MemoryUpkeepStatus::Failed => "failed",
    }
}

fn parse_status(text: &str) -> MemoryUpkeepStatus {
    match text {
        "applied" => MemoryUpkeepStatus::Applied,
        "no_changes" => MemoryUpkeepStatus::NoChanges,
        "skipped" => MemoryUpkeepStatus::Skipped,
        "invalid_output" => MemoryUpkeepStatus::InvalidOutput,
        _ => MemoryUpkeepStatus::Failed,
    }
}

fn report_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryUpkeepReport> {
    let created_ms: i64 = row.get(1)?;
    let scope: String = row.get(2)?;
    let workspace: Option<String> = row.get(3)?;
    let model: Option<String> = row.get(4)?;
    let status: String = row.get(5)?;
    let diff: String = row.get(8)?;
    let skipped: String = row.get(9)?;
    Ok(MemoryUpkeepReport {
        id: row.get(0)?,
        created_ms: SafeU64::saturating(u64::try_from(created_ms).unwrap_or(0)),
        scope: if scope == "workspace" {
            MemoryScope::Workspace
        } else {
            MemoryScope::User
        },
        workspace_id: workspace.map(WorkspaceId::new),
        model_ref: model.and_then(|raw| serde_json::from_str::<ModelRef>(&raw).ok()),
        status: parse_status(&status),
        summary: row.get(6)?,
        batch_id: row.get(7)?,
        diff: serde_json::from_str(&diff).unwrap_or_default(),
        skipped: serde_json::from_str(&skipped).unwrap_or_default(),
        undone: row.get(10)?,
    })
}
