//! Pacific calendar boundaries for daily usage.

// ---------------------------------------------------------------------------
// Exact America/Los_Angeles (Pacific Time) calendar & DST calculations
// ---------------------------------------------------------------------------

/// Converts Unix day number (days since 1970-01-01) to Gregorian `(year, month, day)`.
fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = (y + i64::from(m <= 2)) as i32;
    (year, m as u32, d as u32)
}

/// Converts Gregorian `(year, month, day)` to Unix day number (days since 1970-01-01).
pub fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let y = i64::from(year) - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Day of week for Unix day number: 0 = Sunday, 1 = Monday, ..., 6 = Saturday.
/// 1970-01-01 was Thursday (4).
fn weekday_from_days(days: i64) -> u32 {
    (days + 4).rem_euclid(7) as u32
}

/// Returns the day-of-month of the `nth` Sunday (`nth >= 1`) in `(year, month)`.
fn nth_sunday_of_month(year: i32, month: u32, nth: u32) -> u32 {
    let first_dow = weekday_from_days(days_from_civil(year, month, 1));
    let offset_to_first_sunday = (7 - first_dow) % 7;
    1 + offset_to_first_sunday + (nth - 1) * 7
}

/// Exact UTC offset in seconds for `America/Los_Angeles` at `utc_secs`:
/// - PST (`-28_800` / UTC-8) in winter
/// - PDT (`-25_200` / UTC-7) from 2nd Sunday in March 02:00 PST (10:00 UTC)
///   until 1st Sunday in November 02:00 PDT (09:00 UTC).
#[must_use]
pub fn pacific_offset_secs(utc_secs: i64) -> i64 {
    let (year, _, _) = civil_from_days(utc_secs.div_euclid(86_400));
    let dst_start_day = nth_sunday_of_month(year, 3, 2);
    let dst_end_day = nth_sunday_of_month(year, 11, 1);
    let dst_start_utc = days_from_civil(year, 3, dst_start_day) * 86_400 + 10 * 3_600;
    let dst_end_utc = days_from_civil(year, 11, dst_end_day) * 86_400 + 9 * 3_600;
    if utc_secs >= dst_start_utc && utc_secs < dst_end_utc {
        -7 * 3_600
    } else {
        -8 * 3_600
    }
}

/// Converts a Pacific local calendar date `(year, month, day)` at 00:00:00 local
/// time to exact UTC seconds.
fn pacific_midnight_utc_secs(year: i32, month: u32, day: u32) -> i64 {
    // 00:00 local time never falls on the 02:00 DST transition hour, so probing
    // with PST (-8h) and refining with the exact offset at that instant is exact.
    let approx_utc = days_from_civil(year, month, day) * 86_400 + 8 * 3_600;
    let offset = pacific_offset_secs(approx_utc);
    days_from_civil(year, month, day) * 86_400 - offset
}

/// Current date string `"YYYY-MM-DD"` in Pacific Time (`America/Los_Angeles`).
#[must_use]
pub fn pacific_day_key(now_ms: u64) -> String {
    let utc_secs = (now_ms / 1000) as i64;
    let local_secs = utc_secs + pacific_offset_secs(utc_secs);
    let (year, month, day) = civil_from_days(local_secs.div_euclid(86_400));
    format!("{year:04}-{month:02}-{day:02}")
}

/// Exact UTC epoch milliseconds of 00:00:00 Pacific Time for the day containing `now_ms`.
#[must_use]
pub fn pacific_day_start_ms(now_ms: u64) -> u64 {
    let utc_secs = (now_ms / 1000) as i64;
    let local_secs = utc_secs + pacific_offset_secs(utc_secs);
    let (year, month, day) = civil_from_days(local_secs.div_euclid(86_400));
    let start_secs = pacific_midnight_utc_secs(year, month, day).max(0) as u64;
    start_secs.saturating_mul(1000)
}

/// Exact UTC epoch milliseconds of the next 00:00:00 Pacific Time reset after `now_ms`.
#[must_use]
pub fn next_pacific_midnight_ms(now_ms: u64) -> u64 {
    let utc_secs = (now_ms / 1000) as i64;
    let local_secs = utc_secs + pacific_offset_secs(utc_secs);
    let next_local_day = local_secs.div_euclid(86_400) + 1;
    let (year, month, day) = civil_from_days(next_local_day);
    let next_secs = pacific_midnight_utc_secs(year, month, day).max(0) as u64;
    next_secs.saturating_mul(1000)
}
