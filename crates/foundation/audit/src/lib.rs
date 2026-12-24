//! Append-only, redacted audit log (DES-G3-044).
//!
//! Records are grouped into `audit/<yyyy-mm>.jsonl` by their timestamp and
//! flushed like event-log batches (64 records or 250 ms after the first
//! record). Strings are redacted with
//! [`windagent_redaction::redact_secrets`] before serialisation, so
//! secrets never reach disk. Files are only ever appended to.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use windagent_clock::now_ms;
use windagent_disk::ProfileRoot;
use windagent_redaction::redact_secrets;

pub const AUDIT_SCHEMA_VERSION: u8 = 1;
pub const AUDIT_BATCH_EVENTS: usize = 64;
pub const AUDIT_FLUSH_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditKind {
    Changeset,
    Command,
    WebFetch,
    WebSearch,
    Permission,
    SafetyVerdict,
    ExternalAgent,
    Credential,
    Skill,
    Checkpoint,
    Process,
    Hook,
    Memory,
    /// One background-run auto-allow from the DES-G5-308 table (SEC-G5-103).
    BackgroundAutoAllow,
}

/// One audit line. `data` is schema-free so callers can attach the fields
/// listed in DES-G3-044; every string in it is redacted before writing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditRecord {
    pub v: u8,
    pub ts: i64,
    pub kind: AuditKind,
    pub data: Value,
}

impl AuditRecord {
    pub fn new(kind: AuditKind, data: Value) -> Self {
        Self::at(kind, data, now_ms())
    }

    pub fn at(kind: AuditKind, data: Value, ts: i64) -> Self {
        Self {
            v: AUDIT_SCHEMA_VERSION,
            ts,
            kind,
            data,
        }
    }
}

/// Why a record did not reach the log. Messages never include secret material.
#[derive(Debug)]
pub enum AuditError {
    Io(std::io::Error),
    Json(serde_json::Error),
    /// The log was closed before this call.
    Closed,
    /// The background writer stopped, with its reason.
    Failed(String),
}

pub type Result<T> = std::result::Result<T, AuditError>;

impl fmt::Display for AuditError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "i/o error: {error}"),
            Self::Json(error) => write!(formatter, "json error: {error}"),
            Self::Closed => write!(formatter, "audit writer is closed"),
            Self::Failed(reason) => write!(formatter, "audit writer failed: {reason}"),
        }
    }
}

impl std::error::Error for AuditError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Json(error) => Some(error),
            Self::Closed | Self::Failed(_) => None,
        }
    }
}

impl From<std::io::Error> for AuditError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for AuditError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

enum Command {
    Append(AuditRecord),
    Flush(oneshot::Sender<Result<()>>),
    Close(oneshot::Sender<Result<()>>),
}

/// Observer of written audit records, called with the redacted record.
pub type AuditSink = Arc<dyn Fn(AuditRecord) + Send + Sync>;

/// Batched audit writer. Use [`AuditLog::flush`] or [`AuditLog::close`] to
/// observe write errors.
pub struct AuditLog {
    root: ProfileRoot,
    tx: mpsc::UnboundedSender<Command>,
    failure: Arc<Mutex<Option<String>>>,
    sinks: Mutex<Vec<AuditSink>>,
    join: Option<tokio::task::JoinHandle<()>>,
}

impl windagent_platform::supervisor::SupervisorAudit for AuditLog {
    fn append_process(&self, data: serde_json::Value) {
        let _ = self.append(AuditRecord::new(AuditKind::Process, data));
    }
}

impl AuditLog {
    pub fn open(root: ProfileRoot) -> Result<Self> {
        let handle = tokio::runtime::Handle::try_current()
            .map_err(|_| AuditError::Failed("AuditLog::open needs a tokio runtime".to_string()))?;
        let (tx, rx) = mpsc::unbounded_channel();
        let failure = Arc::new(Mutex::new(None));
        let task_root = root.clone();
        let task_failure = Arc::clone(&failure);
        let join = handle.spawn(run_audit(task_root, rx, task_failure));
        Ok(Self {
            root,
            tx,
            failure,
            sinks: Mutex::new(Vec::new()),
            join: Some(join),
        })
    }

    pub fn root(&self) -> &ProfileRoot {
        &self.root
    }

    /// Adds an observer called with every redacted record before it is
    /// buffered for disk. Sinks run outside the sink list lock.
    pub fn add_sink(&self, sink: AuditSink) {
        self.sinks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(sink);
    }

    pub fn append(&self, record: AuditRecord) -> Result<()> {
        self.check_failure()?;
        let record = redact_record(record);
        let sinks = self
            .sinks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        for sink in sinks {
            sink(record.clone());
        }
        self.tx
            .send(Command::Append(record))
            .map_err(|_| self.closed_error())
    }

    pub async fn flush(&self) -> Result<()> {
        self.check_failure()?;
        let (ack, received) = oneshot::channel();
        self.tx
            .send(Command::Flush(ack))
            .map_err(|_| self.closed_error())?;
        received.await.map_err(|_| self.closed_error())?
    }

    pub async fn close(mut self) -> Result<()> {
        let (ack, received) = oneshot::channel();
        if self.tx.send(Command::Close(ack)).is_err() {
            return Err(self.closed_error());
        }
        let result = received.await.map_err(|_| self.closed_error())?;
        if let Some(join) = self.join.take() {
            join.await
                .map_err(|error| AuditError::Failed(error.to_string()))?;
        }
        result
    }

    fn check_failure(&self) -> Result<()> {
        match self.failure.lock() {
            Ok(failure) => match failure.as_ref() {
                Some(reason) => Err(AuditError::Failed(reason.clone())),
                None => Ok(()),
            },
            Err(_) => Err(AuditError::Failed(
                "audit writer state is poisoned".to_string(),
            )),
        }
    }

    fn closed_error(&self) -> AuditError {
        match self.failure.lock() {
            Ok(failure) => match failure.as_ref() {
                Some(reason) => AuditError::Failed(reason.clone()),
                None => AuditError::Closed,
            },
            Err(_) => AuditError::Closed,
        }
    }
}

/// Redacts every string in the record payload.
fn redact_record(mut record: AuditRecord) -> AuditRecord {
    redact_value(&mut record.data);
    record
}

fn redact_value(value: &mut Value) {
    match value {
        Value::String(text) => {
            let (clean, _) = redact_secrets(text);
            *text = clean;
        }
        Value::Array(items) => {
            for item in items {
                redact_value(item);
            }
        }
        Value::Object(fields) => {
            for field in fields.values_mut() {
                redact_value(field);
            }
        }
        _ => {}
    }
}

async fn run_audit(
    root: ProfileRoot,
    mut rx: mpsc::UnboundedReceiver<Command>,
    failure: Arc<Mutex<Option<String>>>,
) {
    let mut pending: Vec<AuditRecord> = Vec::with_capacity(AUDIT_BATCH_EVENTS);
    let mut deadline: Option<Instant> = None;

    loop {
        let fallback_deadline = Instant::now() + AUDIT_FLUSH_INTERVAL;
        tokio::select! {
            command = rx.recv() => {
                match command {
                    None => {
                        let _ = write_pending(&root, &mut pending).await;
                        return;
                    }
                    Some(Command::Append(record)) => {
                        if pending.is_empty() {
                            deadline = Some(Instant::now() + AUDIT_FLUSH_INTERVAL);
                        }
                        pending.push(record);
                        if pending.len() >= AUDIT_BATCH_EVENTS {
                            deadline = None;
                            if let Err(error) = write_pending(&root, &mut pending).await {
                                set_failure(&failure, &error);
                                return;
                            }
                        }
                    }
                    Some(Command::Flush(ack)) => {
                        deadline = None;
                        match write_pending(&root, &mut pending).await {
                            Ok(()) => {
                                let _ = ack.send(Ok(()));
                            }
                            Err(error) => {
                                let message = error.to_string();
                                let _ = ack.send(Err(error));
                                set_failure_message(&failure, message);
                                return;
                            }
                        }
                    }
                    Some(Command::Close(ack)) => {
                        let result = write_pending(&root, &mut pending).await;
                        if let Err(error) = &result {
                            set_failure_message(&failure, error.to_string());
                        }
                        let _ = ack.send(result);
                        return;
                    }
                }
            }
            () = tokio::time::sleep_until(deadline.unwrap_or(fallback_deadline)), if deadline.is_some() => {
                deadline = None;
                if let Err(error) = write_pending(&root, &mut pending).await {
                    set_failure(&failure, &error);
                    return;
                }
            }
        }
    }
}

async fn write_pending(root: &ProfileRoot, pending: &mut Vec<AuditRecord>) -> Result<()> {
    if pending.is_empty() {
        return Ok(());
    }
    let records = std::mem::take(pending);
    let root = root.clone();
    tokio::task::spawn_blocking(move || write_records(&root, &records))
        .await
        .map_err(|error| AuditError::Failed(error.to_string()))?
}

fn write_records(root: &ProfileRoot, records: &[AuditRecord]) -> Result<()> {
    let mut by_file: BTreeMap<PathBuf, Vec<&AuditRecord>> = BTreeMap::new();
    for record in records {
        let (year, month) = year_month_from_unix_ms(record.ts);
        by_file
            .entry(root.audit_path(year, month))
            .or_default()
            .push(record);
    }
    for (path, records) in by_file {
        let mut buffer = Vec::with_capacity(records.len() * 256);
        for record in records {
            serde_json::to_writer(&mut buffer, record)?;
            buffer.push(b'\n');
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
        file.write_all(&buffer)?;
        file.sync_data()?;
    }
    Ok(())
}

/// UTC year and month of a unix timestamp in milliseconds.
pub fn year_month_from_unix_ms(ts_ms: i64) -> (i32, u32) {
    let days = ts_ms.div_euclid(86_400_000);
    let (year, month, _day) = civil_from_days(days);
    (year, month)
}

/// Howard Hinnant's civil-from-days algorithm.
fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    let year = if month <= 2 { year + 1 } else { year };
    (year as i32, month as u32, day as u32)
}

fn set_failure(failure: &Arc<Mutex<Option<String>>>, error: &AuditError) {
    set_failure_message(failure, error.to_string());
}

fn set_failure_message(failure: &Arc<Mutex<Option<String>>>, message: String) {
    if let Ok(mut slot) = failure.lock() {
        *slot = Some(message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_milliseconds_map_to_utc_year_and_month() {
        assert_eq!(year_month_from_unix_ms(0), (1970, 1));
        // 2026-01-15T00:00:00Z
        assert_eq!(year_month_from_unix_ms(1_768_435_200_000), (2026, 1));
        // 2026-12-31T23:59:59Z
        assert_eq!(year_month_from_unix_ms(1_798_761_599_000), (2026, 12));
    }
}
