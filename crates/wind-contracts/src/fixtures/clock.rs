//! Fake clock fixture: no wall-clock sleeps in tests.

use crate::ports::Clock;
use std::sync::Mutex;
use wind_domain::Timestamp;

#[derive(Debug)]
pub struct FakeClock {
    now: Mutex<Timestamp>,
}

impl FakeClock {
    /// Start at Unix epoch (deterministic baseline).
    pub fn at_epoch() -> Self {
        Self {
            now: Mutex::new(Timestamp::from_unix_seconds(0).expect("epoch is valid")),
        }
    }

    pub fn new(start: Timestamp) -> Self {
        Self {
            now: Mutex::new(start),
        }
    }

    pub fn advance_seconds(&self, seconds: i64) {
        let mut guard = self.now.lock().expect("fake clock poisoned");
        let next = guard.plus_seconds(seconds).expect("fake clock overflow");
        *guard = next;
    }

    pub fn advance_millis(&self, millis: i64) {
        let mut guard = self.now.lock().expect("fake clock poisoned");
        let next = guard.plus_millis(millis).expect("fake clock overflow");
        *guard = next;
    }

    pub fn set(&self, value: Timestamp) {
        *self.now.lock().expect("fake clock poisoned") = value;
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Timestamp {
        *self.now.lock().expect("fake clock poisoned")
    }
}
