//! Persisted USD budget ledger (DES-G4-025).
//!
//! A dedicated SQLite database under `usage/`, not the rebuildable session
//! index: spend must survive an index rebuild. Reservations are dropped when
//! the ledger is reopened, so a host crash never strands budget.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rusqlite::{Connection, params};

use crate::budget::BudgetLedger;

type Result<T> = std::result::Result<T, String>;

const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS budget_ledger (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    budget_id TEXT NOT NULL,
    period_key TEXT NOT NULL,
    micros INTEGER NOT NULL,
    state TEXT NOT NULL,
    created INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS budget_ledger_period
    ON budget_ledger(budget_id, period_key, state);
";

/// Spend kept in SQLite. A ledger that cannot write says so and lets the
/// caller decide; only background calls are refused then.
pub struct SqliteBudgetLedger {
    conn: Mutex<Connection>,
}

impl SqliteBudgetLedger {
    /// Opens (or creates) the ledger and deletes dangling reservations.
    pub fn open(path: &Path) -> std::io::Result<Arc<Self>> {
        Self::open_db(path)
            .map(Arc::new)
            .map_err(std::io::Error::other)
    }

    fn open_db(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(text)?;
        }
        let conn = Connection::open(path).map_err(text)?;
        conn.busy_timeout(Duration::from_secs(5)).map_err(text)?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")
            .map_err(text)?;
        conn.execute_batch(SCHEMA_SQL).map_err(text)?;
        conn.execute("DELETE FROM budget_ledger WHERE state = 'reserved'", [])
            .map_err(text)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn try_reserve(&self, budget_id: &str, period_key: &str, micros: u64) -> Result<u64> {
        let micros = i64::try_from(micros).unwrap_or(i64::MAX);
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO budget_ledger (budget_id, period_key, micros, state, created) \
             VALUES (?1, ?2, ?3, 'reserved', ?4)",
            params![budget_id, period_key, micros, windagent_clock::now_ms()],
        )
        .map_err(text)?;
        Ok(u64::try_from(conn.last_insert_rowid()).unwrap_or(0))
    }

    fn try_settle(&self, reservation: u64, micros: u64) -> Result<()> {
        let id = i64::try_from(reservation).unwrap_or(i64::MAX);
        let micros = i64::try_from(micros).unwrap_or(i64::MAX);
        self.lock()?
            .execute(
                "UPDATE budget_ledger SET micros = ?1, state = 'settled' \
             WHERE id = ?2 AND state = 'reserved'",
                params![micros, id],
            )
            .map_err(text)?;
        Ok(())
    }

    fn try_release(&self, reservation: u64) -> Result<()> {
        let id = i64::try_from(reservation).unwrap_or(i64::MAX);
        self.lock()?
            .execute(
                "DELETE FROM budget_ledger WHERE id = ?1 AND state = 'reserved'",
                [id],
            )
            .map_err(text)?;
        Ok(())
    }

    fn try_totals(&self, budget_id: &str, period_key: &str) -> Result<(u64, u64)> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT \
               COALESCE(SUM(CASE WHEN state = 'settled' THEN micros ELSE 0 END), 0), \
               COALESCE(SUM(CASE WHEN state = 'reserved' THEN micros ELSE 0 END), 0) \
             FROM budget_ledger WHERE budget_id = ?1 AND period_key = ?2",
            params![budget_id, period_key],
            |row| {
                Ok((
                    u64::try_from(row.get::<_, i64>(0)?.max(0)).unwrap_or(0),
                    u64::try_from(row.get::<_, i64>(1)?.max(0)).unwrap_or(0),
                ))
            },
        )
        .map_err(text)
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| "budget ledger lock poisoned".to_string())
    }
}

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn report<T>(what: &str, result: Result<T>) -> Result<T> {
    if let Err(error) = &result {
        eprintln!("windagent-gateway: budget {what} failed: {error}");
    }
    result
}

impl BudgetLedger for SqliteBudgetLedger {
    fn reserve(&self, budget_id: &str, period_key: &str, micros: u64) -> Option<u64> {
        report("reserve", self.try_reserve(budget_id, period_key, micros)).ok()
    }

    fn settle(&self, reservation: Option<u64>, micros: u64) {
        if let Some(reservation) = reservation {
            let _ = report("settle", self.try_settle(reservation, micros));
        }
    }

    fn release(&self, reservation: Option<u64>) {
        if let Some(reservation) = reservation {
            let _ = report("release", self.try_release(reservation));
        }
    }

    fn totals(&self, budget_id: &str, period_key: &str) -> Result<(u64, u64)> {
        report("totals", self.try_totals(budget_id, period_key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spend_survives_restart_and_dangling_reservations_are_dropped() {
        let dir = windagent_testkit::TempDir::new();
        let path = dir.path().join("usage").join("budgets.sqlite");
        {
            let ledger = SqliteBudgetLedger::open(&path).unwrap();
            let settled = ledger.reserve("daily", "2026-12-08", 100);
            ledger.settle(settled, 30);
            ledger.reserve("daily", "2026-12-08", 70);
            assert_eq!(ledger.totals("daily", "2026-12-08").unwrap(), (30, 70));
        }
        let reopened = SqliteBudgetLedger::open(&path).unwrap();
        assert_eq!(
            reopened.totals("daily", "2026-12-08").unwrap(),
            (30, 0),
            "spend stays and dangling reservations are dropped"
        );
        let second = reopened.reserve("daily", "2026-12-08", 5);
        reopened.release(second);
        assert_eq!(reopened.totals("daily", "2026-12-08").unwrap(), (30, 0));
        assert_eq!(reopened.totals("monthly", "2026-12").unwrap(), (0, 0));
    }
}
