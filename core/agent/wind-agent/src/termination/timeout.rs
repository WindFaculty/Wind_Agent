//! Wall-clock timeout for one coding turn.

use std::time::Instant;

/// True once the turn used its whole wall-clock budget.
pub(crate) fn wall_clock_exhausted(started: Instant, max_wall_ms: u64) -> bool {
    started.elapsed().as_millis() as u64 >= max_wall_ms
}
