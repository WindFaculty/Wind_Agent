//! Managed process executor (G04-07).
//!
//! Shell commands are owned processes, never fire-and-forget: every process is
//! bound to the caller's lifetime, runs inside a Job Object with kill-on-close
//! on Windows, has bounded output, a deadline and a cancellation path that
//! terminates the whole tree.

use crate::error::PlatformError;
use crate::process::{ProcessOutcome, ProcessSpec, ProcessStatus, DEFAULT_TIMEOUT_MS};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wind_kernel::CancellationToken;

#[cfg(not(windows))]
use crate::os::portable::launcher as imp;
#[cfg(windows)]
use crate::os::windows::launcher as imp;

pub use imp::LiveProcess;

/// Observer invoked as soon as an owned process starts.
pub type StartObserver = Arc<dyn Fn(&str, u32) + Send + Sync>;

/// Spawns and owns every process of this runtime generation.
pub struct ProcessManager {
    generation: String,
    counter: AtomicU64,
    live: Mutex<BTreeMap<String, Arc<imp::LiveProcess>>>,
    observer: Mutex<Option<StartObserver>>,
}

impl ProcessManager {
    pub fn new(generation: impl Into<String>) -> Self {
        Self {
            generation: generation.into(),
            counter: AtomicU64::new(0),
            live: Mutex::new(BTreeMap::new()),
            observer: Mutex::new(None),
        }
    }

    pub fn generation(&self) -> &str {
        &self.generation
    }

    /// Install (or clear) an observer that records process ownership. The
    /// pipeline sets it for the duration of an executor call.
    pub fn set_start_observer(&self, observer: Option<StartObserver>) {
        if let Ok(mut guard) = self.observer.lock() {
            *guard = observer;
        }
    }

    /// Run one owned process to completion, timeout or cancellation.
    pub fn run(
        &self,
        spec: &ProcessSpec,
        cancel: &CancellationToken,
    ) -> Result<ProcessOutcome, PlatformError> {
        let process_id = format!(
            "proc_{}_{:x}",
            self.generation,
            self.counter.fetch_add(1, Ordering::Relaxed)
        );
        let started = Instant::now();
        let spawned = imp::spawn(spec, &process_id)?;
        let live = Arc::new(spawned);
        if let Some(observer) = self.observer.lock().ok().and_then(|guard| guard.clone()) {
            observer(&process_id, live.pid());
        }
        if let Ok(mut registry) = self.live.lock() {
            registry.insert(process_id.clone(), Arc::clone(&live));
        }
        let timeout = Duration::from_millis(spec.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS).max(1));
        let outcome = live.wait(&process_id, timeout, cancel);
        if let Ok(mut registry) = self.live.lock() {
            registry.remove(&process_id);
        }
        outcome.map(|mut outcome| {
            outcome.duration_ms = started.elapsed().as_millis() as u64;
            outcome
        })
    }

    pub fn status(&self, process_id: &str) -> Option<ProcessStatus> {
        self.live
            .lock()
            .ok()
            .and_then(|registry| registry.get(process_id).map(|live| live.status(process_id)))
    }

    pub fn list_owned(&self) -> Vec<ProcessStatus> {
        self.live
            .lock()
            .map(|registry| registry.iter().map(|(id, live)| live.status(id)).collect())
            .unwrap_or_default()
    }

    pub fn send_stdin(&self, process_id: &str, bytes: &[u8]) -> Result<(), PlatformError> {
        let live = self
            .live
            .lock()
            .ok()
            .and_then(|registry| registry.get(process_id).cloned())
            .ok_or_else(|| PlatformError::ProcessNotFound(process_id.to_string()))?;
        live.write_stdin(bytes)
    }

    /// Terminate one owned process tree.
    pub fn kill(&self, process_id: &str) -> Result<(), PlatformError> {
        let live = self
            .live
            .lock()
            .ok()
            .and_then(|registry| registry.get(process_id).cloned())
            .ok_or_else(|| PlatformError::ProcessNotFound(process_id.to_string()))?;
        live.terminate();
        Ok(())
    }
}
