//! P3.1 retention gate: the periodic purge of raw model-attempt rows.
//!
//! A raw-fact store that only ever grows is a privacy liability, not a
//! feature. This module is the half of P3.1 that deletes: it bounds the table
//! by age so a workspace nobody opens stops accumulating model telemetry.
//!
//! Two rules it follows, both from the same reasoning:
//!
//!   * The purge runs on a **background thread**, never inline with a model
//!     dispatch. Deleting rows is a `BEGIN IMMEDIATE` transaction on the same
//!     single writer as every other mutation, so doing it inline would put a
//!     multi-hundred-row delete between a provider response and the caller's
//!     next step.
//!   * A failed purge **warns and continues**. The next tick retries, and a
//!     gate that stopped running after one transient `SQLITE_BUSY` would be
//!     worse than no gate — it would look enforced.
//!
//! The age bound itself lives on [`ModelAttemptRetention`].

use crate::persistence::model::{purge_expired_attempts, ModelAttemptRetention};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use wind_platform::database::Storage;

/// How often the gate runs when the policy does not say.
pub const DEFAULT_PRUNE_INTERVAL_MS: u64 = 60 * 60 * 1_000;

/// The running gate. Dropping it stops the thread at the next tick.
#[derive(Debug)]
pub struct AttemptRetentionRunner {
    stop: Arc<AtomicBool>,
    /// Rows removed since construction. Read by diagnostics so "the gate is on
    /// and has never run" is distinguishable from "the gate deleted nothing".
    purged: Arc<AtomicU64>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl AttemptRetentionRunner {
    /// Start the gate. Returns a runner that is already stopped when the
    /// policy is disabled — an off gate must not hold a thread.
    pub fn start(storage: Arc<Storage>, retention: ModelAttemptRetention) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let purged = Arc::new(AtomicU64::new(0));
        if !retention.is_enabled() {
            return Self {
                stop,
                purged,
                handle: None,
            };
        }
        let interval = std::cmp::max(retention.retention_ms / 8, 1_000);
        let thread_stop = Arc::clone(&stop);
        let thread_purged = Arc::clone(&purged);
        let handle = std::thread::Builder::new()
            .name("wind-attempt-retention".to_string())
            .spawn(move || {
                purge_loop(storage, retention, interval, thread_stop, thread_purged);
            })
            .ok();
        Self {
            stop,
            purged,
            handle,
        }
    }

    /// Rows removed since the runner started.
    pub fn purged(&self) -> u64 {
        self.purged.load(Ordering::Relaxed)
    }

    /// True when a background thread is actually running.
    pub fn is_running(&self) -> bool {
        self.handle.is_some()
    }

    /// Ask the thread to finish and wait for it.
    ///
    /// `unpark` first so a thread parked mid-interval wakes immediately rather
    /// than finishing its park before noticing the stop flag.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            handle.thread().unpark();
            let _ = handle.join();
        }
    }
}

impl Drop for AttemptRetentionRunner {
    fn drop(&mut self) {
        self.stop();
    }
}

fn purge_loop(
    storage: Arc<Storage>,
    retention: ModelAttemptRetention,
    interval_ms: u64,
    stop: Arc<AtomicBool>,
    purged: Arc<AtomicU64>,
) {
    loop {
        // Park in short slices so `stop` is observed promptly instead of after
        // a whole interval. 200 ms is the granularity the control-plane
        // heartbeat already uses, so shutdown latency matches the rest of the
        // process rather than introducing a second standard.
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(interval_ms);
        while std::time::Instant::now() < deadline {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            std::thread::park_timeout(std::time::Duration::from_millis(200));
        }
        if stop.load(Ordering::SeqCst) {
            return;
        }
        match purge_expired_attempts(&storage, retention, now_ms()) {
            Ok(removed) => {
                if removed > 0 {
                    purged.fetch_add(removed, Ordering::Relaxed);
                    tracing::info!(
                        component = "wind-storage",
                        event = "model_attempt.retention_purged",
                        removed = removed,
                        retention_ms = retention.retention_ms,
                        "raw model attempt rows purged"
                    );
                }
            }
            Err(error) => {
                tracing::warn!(
                    component = "wind-storage",
                    event = "model_attempt.retention_failed",
                    error = %error,
                    "raw model attempt retention gate failed; retrying next tick"
                );
            }
        }
    }
}

/// Wall-clock milliseconds since the Unix epoch.
///
/// The same clock the dispatch path stamps `recorded_at_ms` with, so the gate
/// compares two values produced by one definition.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}
