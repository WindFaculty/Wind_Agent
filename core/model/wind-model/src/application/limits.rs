//! Bounded model concurrency (G03 §77). No unbounded provider fan-out.
//! Moved from `wind-model-gateway` at P05.

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// Counting semaphore with deterministic acquisition timeout.
#[derive(Debug)]
pub struct BoundedSemaphore {
    capacity: usize,
    state: Mutex<usize>,
    signal: Condvar,
}

impl BoundedSemaphore {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            state: Mutex::new(0),
            signal: Condvar::new(),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn active(&self) -> usize {
        *self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Acquire within `timeout`. `None` means the limit was reached.
    ///
    /// The permit owns a reference to the semaphore so it can be moved into a
    /// reaper thread that releases the slot only after a detached provider
    /// worker has actually terminated (G03 bounded concurrency).
    pub fn acquire_timeout(self: &Arc<Self>, timeout: Duration) -> Option<Permit> {
        let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let (mut guard, _) = self
            .signal
            .wait_timeout_while(guard, timeout, |active| *active >= self.capacity)
            .unwrap_or_else(|p| p.into_inner());
        if *guard >= self.capacity {
            return None;
        }
        *guard += 1;
        drop(guard);
        Some(Permit {
            semaphore: Arc::clone(self),
        })
    }
}

/// RAII permit; dropping releases the slot.
pub struct Permit {
    semaphore: Arc<BoundedSemaphore>,
}

impl std::fmt::Debug for Permit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Permit").finish_non_exhaustive()
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut guard = self
            .semaphore
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        *guard = guard.saturating_sub(1);
        self.semaphore.signal.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_concurrency_releases_on_drop() {
        let semaphore = Arc::new(BoundedSemaphore::new(1));
        let permit = semaphore
            .acquire_timeout(Duration::from_millis(10))
            .expect("first permit");
        assert!(semaphore
            .acquire_timeout(Duration::from_millis(10))
            .is_none());
        drop(permit);
        assert!(semaphore
            .acquire_timeout(Duration::from_millis(10))
            .is_some());
    }
}
