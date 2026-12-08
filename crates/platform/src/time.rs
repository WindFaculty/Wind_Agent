//! Local calendar date for budget periods (ADR-G4-002).
//!
//! Budgets reset at local-time day and month boundaries. The only supported
//! production target is Windows; other targets fall back to UTC so tests can
//! still run.

/// Current local `(year, month, day)`.
#[must_use]
pub fn local_today() -> (i32, u32, u32) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::SYSTEMTIME;
        use windows_sys::Win32::System::SystemInformation::GetLocalTime;

        let mut time = SYSTEMTIME::default();
        // SAFETY: GetLocalTime only writes to the provided struct.
        unsafe { GetLocalTime(&mut time) };
        (
            i32::from(time.wYear),
            u32::from(time.wMonth),
            u32::from(time.wDay),
        )
    }
    #[cfg(not(windows))]
    {
        let days = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs() / 86_400)
            .unwrap_or(0);
        civil_date(days)
    }
}

/// Howard Hinnant's `civil_from_days`, used by the non-Windows fallback.
#[cfg(not(windows))]
fn civil_date(days_since_epoch: u64) -> (i32, u32, u32) {
    let z = days_since_epoch as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (
        i32::try_from(year).unwrap_or(1970),
        u32::try_from(month).unwrap_or(1),
        u32::try_from(day).unwrap_or(1),
    )
}
