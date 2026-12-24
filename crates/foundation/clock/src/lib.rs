//! Time: the clock in milliseconds, ids that sort by time, and cron schedules.

use std::time::{SystemTime, UNIX_EPOCH};

mod clock;
pub mod cron;
mod ulid;

pub use clock::{Clock, SystemClock};
pub use ulid::new_ulid;

/// Current unix time in milliseconds.
pub fn now_ms() -> i64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    i64::try_from(millis).unwrap_or(i64::MAX)
}
