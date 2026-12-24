//! Redacted, rotating host log.

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::json;
use windagent_redaction::redact_secrets;

const MAX_HOST_LOG_BYTES: u64 = 10 * 1024 * 1024;

const HOST_LOG_BACKUPS: usize = 6;

/// Redacted rotating host log (`logs/host-<date>.log`, 7 × 10 MB).
pub struct HostLog {
    directory: PathBuf,
    state: Mutex<LogState>,
}

#[derive(Default)]
struct LogState {
    file: Option<fs::File>,
    name: String,
    size: u64,
}

impl HostLog {
    pub fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            state: Mutex::new(LogState::default()),
        }
    }

    /// Appends one redacted JSON line. Logging never fails the caller.
    pub fn log(&self, event: &str, fields: serde_json::Value) {
        let mut entry = json!({ "ts": windagent_store::now_ms(), "event": event });
        if let (Some(target), Some(source)) = (entry.as_object_mut(), fields.as_object()) {
            for (key, value) in source {
                target.insert(key.clone(), value.clone());
            }
        }
        let Ok(serialized) = serde_json::to_string(&entry) else {
            return;
        };
        let (redacted, _) = redact_secrets(&serialized);
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        let today = date_stamp();
        if state.file.is_none() || state.name != today {
            drop(state.file.take());
            let mut size = state.size;
            let file = open_log_file(&self.directory, &today, &mut size);
            state.size = size;
            state.file = file;
            state.name = today;
        }
        if state.size >= MAX_HOST_LOG_BYTES {
            drop(state.file.take());
            rotate_logs(&self.directory, &state.name);
            let mut size = state.size;
            let file = open_log_file(&self.directory, &state.name, &mut size);
            state.size = size;
            state.file = file;
        }
        let Some(file) = state.file.as_mut() else {
            return;
        };
        if writeln_line(file, &redacted).is_ok() {
            state.size = state
                .size
                .saturating_add(redacted.len() as u64)
                .saturating_add(1);
        }
    }
}

fn writeln_line(file: &mut fs::File, line: &str) -> io::Result<()> {
    file.write_all(line.as_bytes())?;
    file.write_all(b"\n")?;
    file.flush()
}

/// UTC `YYYY-MM-DD` from days since the Unix epoch.
fn date_stamp() -> String {
    let days = windagent_store::now_ms().max(0) as u64 / 86_400_000;
    civil_date(days)
}

fn civil_date(days_since_epoch: u64) -> String {
    // Howard Hinnant's civil_from_days.
    let z = days_since_epoch as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

fn open_log_file(directory: &Path, name: &str, size: &mut u64) -> Option<fs::File> {
    fs::create_dir_all(directory).ok()?;
    let path = directory.join(format!("host-{name}.log"));
    let file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok()?;
    *size = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    Some(file)
}

fn rotate_logs(directory: &Path, name: &str) {
    let base = format!("host-{name}");
    let _ = fs::remove_file(directory.join(format!("{base}.{HOST_LOG_BACKUPS}.log")));
    for index in (1..HOST_LOG_BACKUPS).rev() {
        let from = directory.join(format!("{base}.{index}.log"));
        let to = directory.join(format!("{base}.{}.log", index + 1));
        if from.exists() {
            let _ = fs::rename(from, to);
        }
    }
    let current = directory.join(format!("{base}.log"));
    let _ = fs::rename(current, directory.join(format!("{base}.1.log")));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_dates_are_real_utc_dates() {
        assert_eq!(civil_date(0), "1970-01-01");
        assert_eq!(civil_date(19_723), "2024-01-01");
        assert_eq!(civil_date(20_818), "2026-12-31");
    }
}
