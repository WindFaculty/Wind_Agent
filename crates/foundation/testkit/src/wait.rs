use std::time::{Duration, Instant};

/// Polls `predicate` every 25 ms until it is true or `timeout` elapses.
/// Returns the final predicate result, matching the existing host tests.
pub fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if predicate() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    predicate()
}

/// Polls `predicate` every `poll_interval` until it is true, panicking with
/// `"timed out waiting for condition"` after `timeout`.
pub fn wait_until_or_panic(
    timeout: Duration,
    poll_interval: Duration,
    mut predicate: impl FnMut() -> bool,
) {
    let deadline = Instant::now() + timeout;
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for condition");
        std::thread::sleep(poll_interval);
    }
}

/// Polls an optional probe every 50 ms; panics with `timed out waiting for {label}`.
pub fn wait_for_value<T>(
    label: &str,
    timeout: Duration,
    mut probe: impl FnMut() -> Option<T>,
) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = probe() {
            return value;
        }
        if Instant::now() >= deadline {
            panic!("timed out waiting for {label}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
