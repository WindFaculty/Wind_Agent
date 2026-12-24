//! Five-field Vixie cron with IANA timezones (DES-G5-302, ADR-G5-010 D1).
//!
//! Day-of-month/day-of-week use the Vixie OR rule: when both fields are
//! restricted (neither starts with `*`), a day matches when either field
//! matches. A local time inside a DST gap resolves to the next valid
//! instant (the gap end); an ambiguous local time resolves to its first
//! occurrence. Cron granularity is one minute, so no valid expression is
//! denser than once per minute.

use std::collections::BTreeSet;

use jiff::{Timestamp, tz::TimeZone};

const MONTH_NAMES: [(&str, u32); 12] = [
    ("jan", 1),
    ("feb", 2),
    ("mar", 3),
    ("apr", 4),
    ("may", 5),
    ("jun", 6),
    ("jul", 7),
    ("aug", 8),
    ("sep", 9),
    ("oct", 10),
    ("nov", 11),
    ("dec", 12),
];
const DOW_NAMES: [(&str, u32); 7] = [
    ("sun", 0),
    ("mon", 1),
    ("tue", 2),
    ("wed", 3),
    ("thu", 4),
    ("fri", 5),
    ("sat", 6),
];

/// Search window for the next occurrence: long enough to cover the
/// eight-year February-29 gap around a non-leap century year.
const SEARCH_DAYS: i64 = 366 * 8 + 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronExpr {
    minutes: Vec<u32>,
    hours: Vec<u32>,
    dom: BTreeSet<u32>,
    months: BTreeSet<u32>,
    dow: BTreeSet<u32>,
    dom_star: bool,
    dow_star: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronError(pub String);

impl CronError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl std::fmt::Display for CronError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for CronError {}

fn lookup_name(value: &str, names: &[(&str, u32)]) -> Option<u32> {
    let lower = value.to_ascii_lowercase();
    names
        .iter()
        .find(|(name, _)| *name == lower)
        .map(|(_, number)| *number)
}

fn parse_value(token: &str, min: u32, max: u32, names: &[(&str, u32)]) -> Result<u32, CronError> {
    let value = if let Ok(number) = token.parse::<u32>() {
        number
    } else if let Some(number) = lookup_name(token, names) {
        number
    } else {
        return Err(CronError::new(format!("invalid cron value: {token}")));
    };
    if !(min..=max).contains(&value) {
        return Err(CronError::new(format!(
            "cron value {value} outside {min}..={max}"
        )));
    }
    Ok(value)
}

/// Parses one field into its value set; `star` mirrors the Vixie flag for
/// a field whose first character is `*` (including `*/step` forms).
fn parse_field(
    field: &str,
    min: u32,
    max: u32,
    names: &[(&str, u32)],
) -> Result<(BTreeSet<u32>, bool), CronError> {
    if field.is_empty() {
        return Err(CronError::new("empty cron field"));
    }
    let star = field.starts_with('*');
    let mut values = BTreeSet::new();
    for item in field.split(',') {
        if item.is_empty() {
            return Err(CronError::new(format!("empty cron list item in {field}")));
        }
        let (base, step) = match item.split_once('/') {
            Some((base, step)) => {
                let step: u32 = step
                    .parse()
                    .map_err(|_| CronError::new(format!("invalid cron step: {item}")))?;
                if step == 0 {
                    return Err(CronError::new("cron step must be positive"));
                }
                (base, step)
            }
            None => (item, 1),
        };
        let (lo, hi) = if base == "*" {
            (min, max)
        } else if let Some((start, end)) = base.split_once('-') {
            let lo = parse_value(start, min, max, names)?;
            let hi = parse_value(end, min, max, names)?;
            if lo > hi {
                return Err(CronError::new(format!("reversed cron range: {base}")));
            }
            (lo, hi)
        } else {
            let value = parse_value(base, min, max, names)?;
            if item.contains('/') {
                (value, max)
            } else {
                values.insert(value);
                continue;
            }
        };
        let mut current = lo;
        while current <= hi {
            values.insert(current);
            current = current.saturating_add(step);
        }
    }
    if values.is_empty() {
        return Err(CronError::new(format!("cron field has no values: {field}")));
    }
    Ok((values, star))
}

impl CronExpr {
    /// Parses a 5-field cron expression (minute hour dom month dow).
    pub fn parse(expr: &str) -> Result<Self, CronError> {
        let fields: Vec<&str> = expr.split_whitespace().collect();
        if fields.len() != 5 {
            return Err(CronError::new(format!(
                "cron expression needs 5 fields, got {}",
                fields.len()
            )));
        }
        let (minutes, _) = parse_field(fields[0], 0, 59, &[])?;
        let (hours, _) = parse_field(fields[1], 0, 23, &[])?;
        let (dom, dom_star) = parse_field(fields[2], 1, 31, &[])?;
        let (months, _) = parse_field(fields[3], 1, 12, &MONTH_NAMES)?;
        let (dow_raw, dow_star) = parse_field(fields[4], 0, 7, &DOW_NAMES)?;
        // Vixie accepts both 0 and 7 for Sunday.
        let dow: BTreeSet<u32> = dow_raw.iter().map(|day| day % 7).collect();
        Ok(Self {
            minutes: minutes.into_iter().collect(),
            hours: hours.into_iter().collect(),
            dom,
            months,
            dow,
            dom_star,
            dow_star,
        })
    }
}

fn day_matches(cron: &CronExpr, dom: u32, dow: u32) -> bool {
    match (cron.dom_star, cron.dow_star) {
        (true, true) => true,
        (true, false) => cron.dow.contains(&dow),
        (false, true) => cron.dom.contains(&dom),
        (false, false) => cron.dom.contains(&dom) || cron.dow.contains(&dow),
    }
}

/// Resolves an IANA timezone name; `None` means the system timezone.
pub fn time_zone(name: Option<&str>) -> Result<TimeZone, CronError> {
    match name {
        Some(name) => TimeZone::get(name)
            .map_err(|error| CronError::new(format!("unknown timezone {name}: {error}"))),
        None => Ok(TimeZone::system()),
    }
}

fn offset_seconds(tz: &TimeZone, ts_sec: i64) -> Option<i64> {
    let timestamp = Timestamp::from_second(ts_sec).ok()?;
    Some(i64::from(tz.to_offset(timestamp).seconds()))
}

// Howard Hinnant's civil calendar conversions (days since 1970-01-01).
pub(crate) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe as i64 + era * 400 + i64::from(month <= 2);
    (year, month as u32, day as u32)
}

/// Resolves a naive local timestamp (seconds as if UTC) in `tz` to a real
/// Unix timestamp: the first occurrence when the local time is ambiguous,
/// or the gap-end instant when it never occurs (DST jump).
fn resolve_local(tz: &TimeZone, naive_sec: i64) -> Option<i64> {
    const WINDOW: i64 = 2 * 86_400;
    let mut offsets = BTreeSet::new();
    for probe in [naive_sec - WINDOW, naive_sec, naive_sec + WINDOW] {
        if let Some(offset) = offset_seconds(tz, probe) {
            offsets.insert(offset);
        }
    }
    let mut first = None;
    for offset in offsets {
        let candidate = naive_sec - offset;
        if offset_seconds(tz, candidate) == Some(offset) {
            first = Some(first.map_or(candidate, |best: i64| best.min(candidate)));
        }
    }
    if let Some(ts) = first {
        return Some(ts);
    }
    // No offset round-trips: the local time sits in a gap. The next valid
    // instant is the transition itself; binary-search the first second in
    // the window whose offset differs from the window start.
    let start = naive_sec - WINDOW;
    let start_offset = offset_seconds(tz, start)?;
    let (mut lo, mut hi) = (start, naive_sec + WINDOW);
    if offset_seconds(tz, hi) == Some(start_offset) {
        return None;
    }
    while lo + 1 < hi {
        let mid = lo + (hi - lo) / 2;
        if offset_seconds(tz, mid) == Some(start_offset) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Some(hi)
}

/// First fire time strictly after `after_ms`, or `None` when the
/// expression never fires inside the search window.
pub fn next_after(cron: &CronExpr, tz: &TimeZone, after_ms: i64) -> Option<i64> {
    let after_sec = after_ms.div_euclid(1_000);
    let offset = offset_seconds(tz, after_sec)?;
    let start_day = (after_sec + offset).div_euclid(86_400);
    for day_offset in 0..=SEARCH_DAYS {
        let days = start_day + day_offset;
        let (_, month, dom) = civil_from_days(days);
        if !cron.months.contains(&month) {
            continue;
        }
        // 1970-01-01 (day 0) was a Thursday; 0 = Sunday.
        let dow = (days + 4).rem_euclid(7) as u32;
        if !day_matches(cron, dom, dow) {
            continue;
        }
        for hour in &cron.hours {
            for minute in &cron.minutes {
                let naive = days * 86_400 + i64::from(*hour) * 3_600 + i64::from(*minute) * 60;
                let Some(ts) = resolve_local(tz, naive) else {
                    continue;
                };
                let ts_ms = ts.checked_mul(1_000)?;
                if ts_ms > after_ms {
                    return Some(ts_ms);
                }
            }
        }
    }
    None
}

/// Validates one cron schedule + timezone pair for settings.
pub fn validate_schedule(expr: &str, timezone: Option<&str>, label: &str) -> Result<(), String> {
    CronExpr::parse(expr).map_err(|error| format!("{label}.schedule không hợp lệ: {error}"))?;
    time_zone(timezone).map_err(|error| format!("{label}.timezone không hợp lệ: {error}"))?;
    Ok(())
}

/// Next fire time strictly after `now_ms` for a validated schedule.
pub(crate) fn next_due_ms(expr: &str, timezone: Option<&str>, now_ms: i64) -> Option<i64> {
    let cron = CronExpr::parse(expr).ok()?;
    let tz = time_zone(timezone).ok()?;
    next_after(&cron, &tz, now_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc() -> TimeZone {
        TimeZone::UTC
    }

    fn next(expr: &str, tz_name: Option<&str>, after_ms: i64) -> Option<i64> {
        let cron = CronExpr::parse(expr).unwrap();
        let tz = time_zone(tz_name).unwrap();
        next_after(&cron, &tz, after_ms)
    }

    /// 2026-01-01T00:00:00Z.
    const NEW_YEAR_2026: i64 = 1_767_225_600_000;

    #[test]
    fn cron_every_minute_steps_ranges_and_names() {
        // Every minute: next after a whole minute is the following minute.
        assert_eq!(
            next("* * * * *", Some("UTC"), NEW_YEAR_2026),
            Some(NEW_YEAR_2026 + 60_000)
        );
        // Steps: 00:07 -> 00:15 at */15.
        assert_eq!(
            next("*/15 * * * *", Some("UTC"), NEW_YEAR_2026 + 7 * 60_000),
            Some(NEW_YEAR_2026 + 15 * 60_000)
        );
        // Weekday names with an hour range: 2026-01-02 is a Friday;
        // after Friday 17:00 the next fire is Monday 2026-01-05 09:00.
        let friday_17 = NEW_YEAR_2026 + 86_400_000 + 17 * 3_600_000;
        assert_eq!(
            next("0 9-17 * * MON-FRI", Some("UTC"), friday_17),
            Some(NEW_YEAR_2026 + 4 * 86_400_000 + 9 * 3_600_000)
        );
        // Month name: after 2026-01-01, next Feb 1 00:00.
        assert_eq!(
            next("0 0 1 FEB *", Some("UTC"), NEW_YEAR_2026),
            Some(NEW_YEAR_2026 + 31 * 86_400_000)
        );
        // List values: minutes 5 and 25.
        assert_eq!(
            next("5,25 * * * *", Some("UTC"), NEW_YEAR_2026),
            Some(NEW_YEAR_2026 + 5 * 60_000)
        );
        // Sunday as 7.
        assert_eq!(
            next("0 0 * * 7", Some("UTC"), NEW_YEAR_2026),
            Some(NEW_YEAR_2026 + 3 * 86_400_000)
        );
    }

    #[test]
    fn cron_dom_dow_or_rule() {
        // 13th OR Friday: 2026-01-01 is Thursday, so Friday Jan 2 wins.
        assert_eq!(
            next("0 0 13 * FRI", Some("UTC"), NEW_YEAR_2026),
            Some(NEW_YEAR_2026 + 86_400_000)
        );
        // dom-only in January: dow is *, so only the 13th (Tuesday) fires.
        assert_eq!(
            next("0 0 13 * *", Some("UTC"), NEW_YEAR_2026),
            Some(NEW_YEAR_2026 + 12 * 86_400_000)
        );
        // After Friday Jan 9 fire time, the 13th (Tuesday) fires via dom.
        let after_jan9 = NEW_YEAR_2026 + 9 * 86_400_000;
        assert_eq!(
            next("0 0 13 * FRI", Some("UTC"), after_jan9),
            Some(NEW_YEAR_2026 + 12 * 86_400_000)
        );
    }

    #[test]
    fn cron_iana_timezone_uses_zone_offset() {
        // 09:00 in Asia/Ho_Chi_Minh (UTC+7) is 02:00Z.
        assert_eq!(
            next("0 9 * * *", Some("Asia/Ho_Chi_Minh"), NEW_YEAR_2026),
            Some(NEW_YEAR_2026 + 2 * 3_600_000)
        );
        assert!(time_zone(Some("Not/AZone")).is_err());
    }

    #[test]
    fn cron_dst_gap_runs_at_next_valid_time() {
        // America/New_York springs forward 2026-03-08 02:00 -> 03:00.
        // 02:30 does not exist; the next valid instant is 03:00 EDT (07:00Z).
        let after = 1_772_884_800_000; // 2026-03-07T12:00:00Z
        assert_eq!(
            next("30 2 * * *", Some("America/New_York"), after),
            Some(1_772_953_200_000) // 2026-03-08T07:00:00Z
        );
        // The day after, 02:30 EDT exists again (06:30Z).
        assert_eq!(
            next("30 2 * * *", Some("America/New_York"), 1_772_953_200_000),
            Some(1_773_037_800_000) // 2026-03-09T06:30:00Z
        );
    }

    #[test]
    fn cron_dst_ambiguous_takes_first_occurrence() {
        // America/New_York falls back 2026-11-01 02:00 -> 01:00.
        // 01:30 occurs twice; the first is EDT (UTC-4) = 05:30Z.
        let after = 1_793_505_600_000; // 2026-11-01T04:00:00Z (00:00 EDT)
        assert_eq!(
            next("30 1 * * *", Some("America/New_York"), after),
            Some(1_793_511_000_000) // 2026-11-01T05:30:00Z
        );
        let _ = utc();
    }

    #[test]
    fn cron_invalid_expressions_rejected() {
        for expr in [
            "",
            "* * * *",
            "* * * * * *",
            "61 * * * *",
            "* 24 * * *",
            "*/0 * * * *",
            "0 0 0 * *",
            "0 0 32 * *",
            "0 0 * 13 *",
            "0 0 * * 8",
            "0 0 * * FOO",
            "0 0 * FOO *",
            "5-2 * * * *",
            "a b c d e",
            "0,,1 * * * *",
            "@daily",
        ] {
            assert!(
                CronExpr::parse(expr).is_err(),
                "expected rejection: {expr:?}"
            );
        }
        // Feb 31 never fires but parses; next_after exhausts the window.
        let cron = CronExpr::parse("0 0 31 2 *").unwrap();
        assert_eq!(next_after(&cron, &utc(), NEW_YEAR_2026), None);
    }

    #[test]
    fn validate_schedule_accepts_and_rejects_cron_and_timezone() {
        assert!(validate_schedule("0 8-20/4 * * 1-5", None, "look_around").is_ok());
        assert!(validate_schedule("0 3 * * *", Some("Asia/Ho_Chi_Minh"), "upkeep").is_ok());
        assert!(validate_schedule("not a cron", None, "look_around").is_err());
        assert!(validate_schedule("0 3 * * *", Some("Not/AZone"), "upkeep").is_err());
    }

    #[test]
    fn next_due_is_strictly_after_now_for_valid_schedules() {
        let now = 1_700_000_000_000i64;
        let next = next_due_ms("0 3 * * *", None, now).expect("next fire");
        assert!(next > now);
        assert!(next - now <= 86_400_000 + 3_600_000);
        assert!(next_due_ms("bad", None, now).is_none());
    }
}
