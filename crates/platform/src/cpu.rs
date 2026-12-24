//! System processor time from `GetSystemTimes`, for the host metrics history.

use std::time::Duration;

/// Processor time used by all processors since the system started, idle time
/// excluded. `None` when the call fails or on systems without the API.
#[must_use]
pub fn system_cpu_time() -> Option<Duration> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::GetSystemTimes;

        let mut idle = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let mut kernel = idle;
        let mut user = idle;
        // SAFETY: `GetSystemTimes` writes three `FILETIME` structs through the
        // pointers; all three are valid for the duration of the call.
        if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
            return None;
        }
        let ticks =
            |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
        // Kernel time includes idle time, so busy time is kernel + user - idle.
        let busy = ticks(kernel)
            .saturating_add(ticks(user))
            .saturating_sub(ticks(idle));
        Some(ticks_to_duration(busy))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

#[cfg(windows)]
fn ticks_to_duration(ticks: u64) -> Duration {
    const TICKS_PER_SECOND: u64 = 10_000_000;
    Duration::new(
        ticks / TICKS_PER_SECOND,
        ((ticks % TICKS_PER_SECOND) * 100) as u32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn system_cpu_time_is_readable_and_grows_or_stays_level() {
        let first = system_cpu_time().expect("GetSystemTimes");
        let mut spins = 0u64;
        let deadline = std::time::Instant::now() + Duration::from_millis(30);
        while std::time::Instant::now() < deadline {
            spins = spins.wrapping_add(1);
            std::hint::black_box(spins);
        }
        let second = system_cpu_time().expect("GetSystemTimes again");
        assert!(second >= first, "{second:?} went back from {first:?}");
    }
}
