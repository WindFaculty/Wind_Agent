//! Bounded single-writer queue and unit-of-work transactions (G02-01, G02-03).
//!
//! All mutations of a storage root funnel through one writer thread and one
//! `BEGIN IMMEDIATE` transaction per unit of work. Subscribers never observe
//! uncommitted state: the caller publishes events only after `commit` returns.

use super::connection::{open_writer, ConnectionSettings, PragmaReport};
use super::error::StorageError;
use super::fault::{crash_if, FaultPoint};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Opaque write transaction token. Repositories accept it; business runtime
/// code passes it through without ever writing SQL.
pub struct WriteTx<'a> {
    pub(crate) connection: &'a Connection,
}

impl<'a> WriteTx<'a> {
    pub(crate) fn new(connection: &'a Connection) -> Self {
        Self { connection }
    }

    /// View the transaction connection as a read connection so repositories can
    /// read authoritative state inside the same unit of work.
    pub fn as_read(&self) -> super::reader::ReadConn<'a> {
        super::reader::ReadConn::new(self.connection)
    }

    /// Underlying SQLite handle. Storage adapters and storage's own
    /// integration tests use it; business runtime code must never see it.
    pub fn raw(&self) -> &Connection {
        self.connection
    }
}

type Job = Box<dyn FnOnce(&mut Connection) + Send + 'static>;

struct WriterState {
    queue_depth: AtomicUsize,
    committed: AtomicUsize,
    failed: AtomicUsize,
    db_busy: AtomicUsize,
}

impl WriterState {
    fn new() -> Self {
        Self {
            queue_depth: AtomicUsize::new(0),
            committed: AtomicUsize::new(0),
            failed: AtomicUsize::new(0),
            db_busy: AtomicUsize::new(0),
        }
    }
}

/// Handle to the single writer thread.
pub struct WriterHandle {
    // `Option` so shutdown can drop the sender *before* joining the thread,
    // otherwise `recv()` would never observe the disconnect.
    sender: Mutex<Option<SyncSender<Job>>>,
    state: Arc<WriterState>,
    enqueue_timeout: Duration,
    path: PathBuf,
    join: Mutex<Option<JoinHandle<()>>>,
    pragma_report: PragmaReport,
}

impl WriterHandle {
    /// Start the writer thread. The database must already be migrated.
    pub fn start(
        path: &Path,
        settings: ConnectionSettings,
        queue_capacity: u32,
        enqueue_timeout_ms: u64,
    ) -> Result<Self, StorageError> {
        let (connection, report) = open_writer(path, settings)?;
        let capacity = capacity_from_queue_size(queue_capacity);
        let (sender, receiver) = mpsc::sync_channel::<Job>(capacity);
        let state = Arc::new(WriterState::new());
        let thread_state = Arc::clone(&state);
        let thread_path = path.to_path_buf();
        let join = thread::Builder::new()
            .name("wind-storage-writer".to_string())
            .spawn(move || writer_loop(connection, receiver, thread_state, thread_path))
            .map_err(|error| StorageError::io(path, error))?;
        Ok(Self {
            sender: Mutex::new(Some(sender)),
            state,
            enqueue_timeout: Duration::from_millis(enqueue_timeout_ms),
            path: path.to_path_buf(),
            join: Mutex::new(Some(join)),
            pragma_report: report,
        })
    }

    pub fn pragma_report(&self) -> &PragmaReport {
        &self.pragma_report
    }

    pub fn queue_depth(&self) -> usize {
        self.state.queue_depth.load(Ordering::Relaxed)
    }

    pub fn committed_transactions(&self) -> usize {
        self.state.committed.load(Ordering::Relaxed)
    }

    pub fn failed_transactions(&self) -> usize {
        self.state.failed.load(Ordering::Relaxed)
    }

    pub fn db_busy_count(&self) -> usize {
        self.state.db_busy.load(Ordering::Relaxed)
    }

    /// Execute a unit of work in one `BEGIN IMMEDIATE ... COMMIT` transaction.
    ///
    /// The closure must be self-contained and short: it runs on the writer
    /// thread and must never wait for model/tool/approval/network/user input
    /// (G02 §3.3).
    pub fn commit<T, F>(&self, work: F) -> Result<T, StorageError>
    where
        T: Send + 'static,
        F: FnOnce(&WriteTx<'_>) -> Result<T, StorageError> + Send + 'static,
    {
        crash_if(FaultPoint::BeforeBegin);
        let (result_sender, result_receiver) = mpsc::sync_channel(1);
        let job: Job = Box::new(move |connection: &mut Connection| {
            let started = Instant::now();
            let result = run_unit_of_work(connection, work);
            let outcome = if result.is_ok() {
                "committed"
            } else {
                "rolled_back"
            };
            tracing::info!(
                component = "wind-storage",
                event = "transaction.completed",
                outcome,
                duration_ms = started.elapsed().as_millis() as u64,
                "unit of work finished"
            );
            let _ = result_sender.send(result);
        });
        self.submit(job)?;
        let result = result_receiver
            .recv()
            .map_err(|_| StorageError::WriterUnavailable)?;
        match &result {
            Ok(_) => {
                self.state.committed.fetch_add(1, Ordering::Relaxed);
                crash_if(FaultPoint::AfterCommit);
            }
            Err(StorageError::DatabaseBusy) => {
                self.state.failed.fetch_add(1, Ordering::Relaxed);
                self.state.db_busy.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(
                    component = "wind-storage",
                    event = "transaction.busy",
                    db_busy_count = self.state.db_busy.load(Ordering::Relaxed) as u64
                );
            }
            Err(_) => {
                self.state.failed.fetch_add(1, Ordering::Relaxed);
            }
        }
        result
    }

    fn submit(&self, job: Job) -> Result<(), StorageError> {
        let sender_guard = self.sender.lock().expect("writer sender lock");
        let Some(sender) = sender_guard.as_ref() else {
            return Err(StorageError::WriterUnavailable);
        };
        let deadline = Instant::now() + self.enqueue_timeout;
        let mut job = Some(job);
        loop {
            let pending = job.take().expect("job is moved exactly once");
            match sender.try_send(pending) {
                Ok(()) => {
                    self.state.queue_depth.fetch_add(1, Ordering::Relaxed);
                    tracing::debug!(
                        component = "wind-storage",
                        event = "writer_queue.enqueued",
                        writer_queue_depth = self.queue_depth() as u64
                    );
                    return Ok(());
                }
                Err(TrySendError::Full(returned)) => {
                    if Instant::now() >= deadline {
                        return Err(StorageError::WriterUnavailable);
                    }
                    job = Some(returned);
                    thread::sleep(Duration::from_millis(1));
                }
                Err(TrySendError::Disconnected(_)) => return Err(StorageError::WriterUnavailable),
            }
        }
    }

    /// Stop the writer after draining queued work (bounded shutdown).
    pub fn shutdown(&self) {
        // Dropping the sender closes the channel; the thread exits its loop.
        self.sender.lock().expect("writer sender lock").take();
        let mut guard = self.join.lock().expect("writer join lock");
        if let Some(join) = guard.take() {
            let deadline = Instant::now() + Duration::from_millis(5_000);
            while self.queue_depth() > 0 && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(1));
            }
            let _ = join.join();
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for WriterHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn capacity_from_queue_size(queue_size: u32) -> usize {
    // The bound is deliberately finite; a zero capacity would make every
    // concurrent submit fail, so clamp to at least one.
    queue_size.max(1) as usize
}

fn run_unit_of_work<T, F>(connection: &mut Connection, work: F) -> Result<T, StorageError>
where
    F: FnOnce(&WriteTx<'_>) -> Result<T, StorageError>,
{
    connection
        .execute_batch("BEGIN IMMEDIATE")
        .map_err(StorageError::from)?;
    let tx = WriteTx::new(connection);
    match work(&tx) {
        Ok(value) => {
            connection
                .execute_batch("COMMIT")
                .map_err(StorageError::from)?;
            Ok(value)
        }
        Err(error) => {
            let _ = connection.execute_batch("ROLLBACK");
            Err(error)
        }
    }
}

fn writer_loop(
    mut connection: Connection,
    receiver: Receiver<Job>,
    state: Arc<WriterState>,
    path: PathBuf,
) {
    while let Ok(job) = receiver.recv() {
        state.queue_depth.fetch_sub(1, Ordering::Relaxed);
        job(&mut connection);
    }
    tracing::debug!(
        component = "wind-storage",
        event = "writer.stopped",
        path = %path.display(),
        committed = state.committed.load(Ordering::Relaxed) as u64,
        failed = state.failed.load(Ordering::Relaxed) as u64
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::connection::Durability;
    use crate::database::migration;
    use crate::database::paths::StoragePaths;
    use std::sync::atomic::AtomicBool;

    fn settings() -> ConnectionSettings {
        ConnectionSettings {
            durability: Durability::Normal,
            busy_timeout_ms: 2_000,
        }
    }

    fn prepared_writer() -> (tempfile::TempDir, WriterHandle) {
        let dir = tempfile::tempdir().unwrap();
        let paths = StoragePaths::from_workspace(dir.path(), ".wind").unwrap();
        paths.ensure().unwrap();
        let (mut connection, _) =
            crate::database::connection::open_writer(&paths.database_path(), settings()).unwrap();
        migration::migrate(&mut connection, None).unwrap();
        drop(connection);
        let writer = WriterHandle::start(&paths.database_path(), settings(), 64, 250).unwrap();
        (dir, writer)
    }

    #[test]
    fn commit_persists_and_rollback_does_not() {
        let (_dir, writer) = prepared_writer();
        writer
            .commit(|tx| {
                tx.connection
                    .execute(
                        "INSERT INTO principals(principal_id, kind, created_at)
                         VALUES ('prn_a', 'local_user', '2026-09-11T00:00:00Z')",
                        [],
                    )
                    .map_err(StorageError::from)?;
                Ok(())
            })
            .unwrap();
        let failed: Result<(), StorageError> = writer.commit(|tx| {
            tx.connection
                .execute(
                    "INSERT INTO principals(principal_id, kind, created_at)
                     VALUES ('prn_b', 'local_user', '2026-09-11T00:00:00Z')",
                    [],
                )
                .map_err(StorageError::from)?;
            Err(StorageError::Invariant("abort".to_string()))
        });
        assert!(failed.is_err());

        let connection = Connection::open(writer.path()).unwrap();
        let count: i64 = connection
            .query_row("SELECT COUNT(*) FROM principals", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);
        assert_eq!(writer.committed_transactions(), 1);
        assert_eq!(writer.failed_transactions(), 1);
    }

    #[test]
    fn writer_is_single_threaded_and_serializes_commits() {
        let (_dir, writer) = prepared_writer();
        let writer = Arc::new(writer);
        let ran_first = Arc::new(AtomicBool::new(false));
        let mut handles = Vec::new();
        for index in 0..8 {
            let writer = Arc::clone(&writer);
            let ran_first = Arc::clone(&ran_first);
            handles.push(thread::spawn(move || {
                writer
                    .commit(move |tx| {
                        if index == 0 {
                            ran_first.store(true, Ordering::SeqCst);
                        }
                        tx.connection
                            .execute(
                                "INSERT INTO principals(principal_id, kind, created_at)
                                 VALUES (?1, 'local_user', '2026-09-11T00:00:00Z')",
                                rusqlite::params![format!("prn_{index}")],
                            )
                            .map_err(StorageError::from)?;
                        Ok(())
                    })
                    .unwrap();
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let connection = Connection::open(writer.path()).unwrap();
        let count: i64 = connection
            .query_row("SELECT COUNT(*) FROM principals", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 8);
    }
}
