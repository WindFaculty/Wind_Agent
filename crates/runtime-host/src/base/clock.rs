//! Time source that tests can replace.

use std::time::Instant;

/// Injectable clock: wall time decides due rows, monotonic time decides
/// leases. Tests drive a fake clock and never sleep.
pub trait Clock: Send + Sync + 'static {
    fn wall_ms(&self) -> i64;
    fn mono_ms(&self) -> i64;
}

/// Production clock: system wall time plus a process-local monotonic base.
pub struct SystemClock {
    started: Instant,
}

impl SystemClock {
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn wall_ms(&self) -> i64 {
        windagent_store::now_ms()
    }

    fn mono_ms(&self) -> i64 {
        i64::try_from(self.started.elapsed().as_millis()).unwrap_or(i64::MAX)
    }
}
