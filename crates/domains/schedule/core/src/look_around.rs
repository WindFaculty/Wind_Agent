//! Look around: when the next report is due, and the reports themselves.

use std::sync::Arc;

use windagent_clock::cron::next_due_ms;
use windagent_db::rusqlite::{self, OptionalExtension, params};
use windagent_db::{Db, DbResult, Migration, to_i64, to_safe};
use windagent_memory_api::{LookAroundReport, LookAroundSettings, LookAroundStatus};
use windagent_types::{ModelRef, SafeU64, WorkspaceId};

/// Older reports are deleted.
const MAX_REPORTS: usize = 20;
const ONE_DAY_MS: i64 = 86_400_000;

const MIGRATIONS: &[Migration] = &[Migration::sql(
    1,
    "
CREATE TABLE look_around_schedule (
    only INTEGER PRIMARY KEY CHECK (only = 1),
    next_run_ms INTEGER,
    last_run_ms INTEGER
);
INSERT INTO look_around_schedule (only) VALUES (1);
CREATE TABLE look_around_reports (
    id TEXT PRIMARY KEY,
    created_ms INTEGER NOT NULL,
    trigger_kind TEXT NOT NULL,
    workspace_id TEXT,
    model_ref TEXT,
    status TEXT NOT NULL,
    summary TEXT NOT NULL,
    suggestions_json TEXT NOT NULL,
    input_counts_json TEXT NOT NULL,
    dismissed_ms INTEGER
);
CREATE INDEX look_around_reports_created ON look_around_reports(created_ms DESC);
",
)];

pub struct LookAroundStore {
    db: Arc<Db>,
}

impl LookAroundStore {
    pub fn open(db: Arc<Db>) -> DbResult<Self> {
        db.migrate("look_around", MIGRATIONS)?;
        Ok(Self { db })
    }

    /// Whether a report is due, without claiming it. The first look only sets
    /// the time.
    pub fn is_due(&self, settings: &LookAroundSettings, now_ms: i64) -> DbResult<bool> {
        self.db.read(|conn| {
            let next: Option<i64> =
                conn.query_row("SELECT next_run_ms FROM look_around_schedule", [], |row| {
                    row.get(0)
                })?;
            if let Some(next) = next {
                return Ok(next <= now_ms);
            }
            conn.execute(
                "UPDATE look_around_schedule SET next_run_ms=?1",
                [next_run(settings, now_ms)],
            )?;
            Ok(false)
        })
    }

    /// Claims a due report by moving on to the next time; false when nothing
    /// is due.
    pub fn take_due(&self, settings: &LookAroundSettings, now_ms: i64) -> DbResult<bool> {
        self.db.read(|conn| {
            let taken = conn.execute(
                "UPDATE look_around_schedule SET next_run_ms=?1 WHERE next_run_ms<=?2",
                [next_run(settings, now_ms), now_ms],
            )?;
            Ok(taken > 0)
        })
    }

    pub fn last_run_ms(&self) -> DbResult<Option<i64>> {
        self.db.read(|conn| {
            Ok(
                conn.query_row("SELECT last_run_ms FROM look_around_schedule", [], |row| {
                    row.get(0)
                })?,
            )
        })
    }

    pub fn record_run(&self, now_ms: i64) -> DbResult<()> {
        self.db.read(|conn| {
            conn.execute("UPDATE look_around_schedule SET last_run_ms=?1", [now_ms])?;
            Ok(())
        })
    }

    /// Newest first.
    pub fn reports(&self, limit: usize) -> DbResult<Vec<LookAroundReport>> {
        let limit = to_i64(limit.clamp(1, MAX_REPORTS) as u64);
        self.db.read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, created_ms, trigger_kind, workspace_id, model_ref, status, summary, \
                 suggestions_json, input_counts_json, dismissed_ms \
                 FROM look_around_reports ORDER BY created_ms DESC, rowid DESC LIMIT ?1",
            )?;
            let rows = stmt.query_map([limit], report_from_row)?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
    }

    pub fn add_report(&self, report: &LookAroundReport) -> DbResult<()> {
        let model = report
            .model_ref
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let suggestions = serde_json::to_string(&report.suggestions)?;
        let counts = serde_json::to_string(&report.input_counts)?;
        self.db.immediate(|tx| {
            tx.execute(
                "INSERT OR REPLACE INTO look_around_reports \
                 (id, created_ms, trigger_kind, workspace_id, model_ref, status, summary, \
                  suggestions_json, input_counts_json, dismissed_ms) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    report.id,
                    to_i64(report.created_ms.get()),
                    report.trigger_kind,
                    report.workspace_id.as_ref().map(WorkspaceId::as_str),
                    model,
                    status_text(report.status),
                    report.summary,
                    suggestions,
                    counts,
                    report.dismissed_ms.map(|ms| to_i64(ms.get())),
                ],
            )?;
            tx.execute(
                "DELETE FROM look_around_reports WHERE id NOT IN \
                 (SELECT id FROM look_around_reports ORDER BY created_ms DESC, rowid DESC LIMIT ?1)",
                [to_i64(MAX_REPORTS as u64)],
            )?;
            Ok(())
        })
    }

    /// When the report was dismissed: `now_ms`, or earlier if it already was.
    /// `None` when there is no such report.
    pub fn dismiss(&self, id: &str, now_ms: i64) -> DbResult<Option<SafeU64>> {
        self.db.read(|conn| {
            let dismissed: Option<i64> = conn
                .query_row(
                    "UPDATE look_around_reports SET dismissed_ms=COALESCE(dismissed_ms, ?2) \
                     WHERE id=?1 RETURNING dismissed_ms",
                    params![id, now_ms],
                    |row| row.get(0),
                )
                .optional()?;
            Ok(dismissed.map(to_safe))
        })
    }
}

fn next_run(settings: &LookAroundSettings, now_ms: i64) -> i64 {
    next_due_ms(&settings.schedule, settings.timezone.as_deref(), now_ms)
        .unwrap_or_else(|| now_ms.saturating_add(ONE_DAY_MS))
}

fn report_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<LookAroundReport> {
    let model: Option<String> = row.get(4)?;
    Ok(LookAroundReport {
        id: row.get(0)?,
        created_ms: to_safe(row.get(1)?),
        trigger_kind: row.get(2)?,
        workspace_id: row.get::<_, Option<String>>(3)?.map(WorkspaceId::new),
        model_ref: model.and_then(|text| serde_json::from_str::<ModelRef>(&text).ok()),
        status: parse_status(&row.get::<_, String>(5)?),
        summary: row.get(6)?,
        suggestions: serde_json::from_str(&row.get::<_, String>(7)?).unwrap_or_default(),
        input_counts: serde_json::from_str(&row.get::<_, String>(8)?).unwrap_or_default(),
        dismissed_ms: row.get::<_, Option<i64>>(9)?.map(to_safe),
    })
}

fn status_text(status: LookAroundStatus) -> &'static str {
    match status {
        LookAroundStatus::Ok => "ok",
        LookAroundStatus::InvalidOutput => "invalid_output",
        LookAroundStatus::Failed => "failed",
    }
}

fn parse_status(text: &str) -> LookAroundStatus {
    match text {
        "ok" => LookAroundStatus::Ok,
        "invalid_output" => LookAroundStatus::InvalidOutput,
        _ => LookAroundStatus::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (LookAroundStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Db::open(dir.path().join("work.db")).unwrap());
        (LookAroundStore::open(db).unwrap(), dir)
    }

    fn report(id: &str, at: i64) -> LookAroundReport {
        LookAroundReport {
            id: id.to_string(),
            created_ms: to_safe(at),
            trigger_kind: "manual".to_string(),
            workspace_id: Some(WorkspaceId::new("w1")),
            model_ref: None,
            status: LookAroundStatus::InvalidOutput,
            summary: "không đọc được".to_string(),
            suggestions: Vec::new(),
            input_counts: [("runs".to_string(), SafeU64::new(3))].into(),
            dismissed_ms: None,
        }
    }

    #[test]
    fn a_due_report_is_claimed_once() {
        let (store, _dir) = store();
        let settings = LookAroundSettings::default();
        let now = 1_700_000_000_000;
        assert!(!store.is_due(&settings, now).unwrap(), "first look");
        assert!(!store.take_due(&settings, now).unwrap());
        let later = next_run(&settings, now);
        assert!(store.is_due(&settings, later).unwrap());
        assert!(store.take_due(&settings, later).unwrap());
        assert!(!store.take_due(&settings, later).unwrap());

        assert_eq!(store.last_run_ms().unwrap(), None);
        store.record_run(later).unwrap();
        assert_eq!(store.last_run_ms().unwrap(), Some(later));
    }

    #[test]
    fn the_newest_reports_are_kept_and_dismissed_once() {
        let (store, _dir) = store();
        for at in 1..=25 {
            store.add_report(&report(&format!("r{at}"), at)).unwrap();
        }
        let kept = store.reports(100).unwrap();
        assert_eq!(kept.len(), MAX_REPORTS);
        assert_eq!(kept[0], report("r25", 25));
        assert_eq!(store.dismiss("r25", 40).unwrap(), Some(SafeU64::new(40)));
        assert_eq!(store.dismiss("r25", 50).unwrap(), Some(SafeU64::new(40)));
        assert_eq!(store.dismiss("r1", 50).unwrap(), None);
    }
}
