use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rusqlite::Connection;
use sha2::{Digest, Sha256};

pub const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS artifact_metadata(
  artifact_id TEXT PRIMARY KEY,
  rel_path TEXT NOT NULL,
  sha256 TEXT NOT NULL,
  size INTEGER NOT NULL,
  committed_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS artifact_orphans(
  rel_path TEXT PRIMARY KEY,
  kind TEXT NOT NULL,
  first_seen_at TEXT NOT NULL,
  resolved_at TEXT
);
"#;

pub struct Store {
    pub root: PathBuf,
}

pub struct CommitOutcome {
    pub final_rel: String,
    pub sha256: String,
    pub size: usize,
}

impl Store {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        fs::create_dir_all(root.join("tmp")).unwrap();
        fs::create_dir_all(root.join("artifacts")).unwrap();
        fs::create_dir_all(root.join("quarantine")).unwrap();
        Store { root }
    }

    pub fn connection(&self) -> Connection {
        let connection = Connection::open(self.root.join("artifacts.db")).unwrap();
        connection.pragma_update(None, "journal_mode", "WAL").unwrap();
        connection.pragma_update(None, "foreign_keys", "ON").unwrap();
        connection.pragma_update(None, "busy_timeout", "5000").unwrap();
        connection.execute_batch(SCHEMA_SQL).unwrap();
        connection
    }

    pub fn temp_path(&self, artifact_id: &str) -> PathBuf {
        self.root.join("tmp").join(format!("{artifact_id}.tmp"))
    }

    pub fn inflight_path(&self, artifact_id: &str) -> PathBuf {
        self.root.join("tmp").join(format!("{artifact_id}.tmp.inflight"))
    }

    pub fn final_rel(&self, artifact_id: &str) -> String {
        let prefix = &artifact_id[..2.min(artifact_id.len())];
        format!("artifacts/{prefix}/{artifact_id}/artifact.bin")
    }

    pub fn final_path(&self, artifact_id: &str) -> PathBuf {
        self.root.join(self.final_rel(artifact_id))
    }

    pub fn write_temp(&self, artifact_id: &str, bytes: &[u8]) -> PathBuf {
        let path = self.temp_path(artifact_id);
        fs::write(
            self.inflight_path(artifact_id),
            format!("pid={} at=unix:{}\n", std::process::id(), unix_now()),
        )
        .unwrap();
        let mut file = File::create(&path).unwrap();
        file.write_all(bytes).unwrap();
        file.flush().unwrap();
        file.sync_all().unwrap();
        path
    }

    pub fn commit(&self, artifact_id: &str, bytes: &[u8]) -> CommitOutcome {
        let temp = self.write_temp(artifact_id, bytes);
        let final_path = self.final_path(artifact_id);
        fs::create_dir_all(final_path.parent().unwrap()).unwrap();
        fs::rename(&temp, &final_path).unwrap();
        let outcome = self.commit_metadata(artifact_id, bytes);
        fs::remove_file(self.inflight_path(artifact_id)).ok();
        outcome
    }

    pub fn commit_metadata(&self, artifact_id: &str, bytes: &[u8]) -> CommitOutcome {
        let hash = hex_sha256(bytes);
        let rel = self.final_rel(artifact_id);
        let connection = self.connection();
        connection
            .execute(
                "INSERT INTO artifact_metadata(artifact_id, rel_path, sha256, size, committed_at)
                 VALUES(?1, ?2, ?3, ?4, datetime('now'))",
                rusqlite::params![artifact_id, rel, hash, bytes.len() as i64],
            )
            .unwrap();
        CommitOutcome {
            final_rel: rel,
            sha256: hash,
            size: bytes.len(),
        }
    }
}

pub fn hex_sha256(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Default)]
pub struct ReconcileReport {
    pub metadata_unresolved: Vec<String>,
    pub hash_mismatches: Vec<String>,
    pub protected: Vec<String>,
    pub temp_removed: Vec<String>,
    pub final_quarantined: Vec<String>,
}

pub fn reconcile(store: &Store, grace: Duration) -> ReconcileReport {
    let connection = store.connection();
    let now = SystemTime::now();
    let mut report = ReconcileReport::default();

    let mut statement = connection
        .prepare("SELECT artifact_id, rel_path, sha256, size FROM artifact_metadata")
        .unwrap();
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })
        .unwrap();
    for row in rows {
        let (artifact_id, rel_path, sha256, size) = row.unwrap();
        let path = store.root.join(&rel_path);
        if !path.exists() {
            report.metadata_unresolved.push(rel_path.clone());
            continue;
        }
        let bytes = fs::read(&path).unwrap_or_default();
        if bytes.len() as i64 != size || hex_sha256(&bytes) != sha256 {
            report.hash_mismatches.push(rel_path.clone());
        }
        let _ = artifact_id;
    }

    let tmp_dir = store.root.join("tmp");
    if let Ok(entries) = fs::read_dir(&tmp_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let file_name = path.file_name().unwrap().to_string_lossy().to_string();
            if file_name.ends_with(".inflight") {
                continue;
            }
            let rel = path
                .strip_prefix(&store.root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let marker = store.inflight_path(
                &file_name
                    .strip_suffix(".tmp")
                    .unwrap_or(&file_name)
                    .to_string(),
            );
            let owner = read_owner_pid(&marker);
            let age = file_age(&path, now);
            let active_owner = owner.is_some_and(owner_alive);
            if active_owner || (owner.is_some() && age < grace) || (owner.is_none() && age < grace) {
                record_orphan(&connection, &rel, "temp");
                report.protected.push(rel);
                continue;
            }
            fs::remove_file(&path).ok();
            fs::remove_file(&marker).ok();
            report.temp_removed.push(rel.clone());
            record_orphan(&connection, &rel, "temp");
            resolve_orphan(&connection, &rel);
        }
    }

    let artifacts_dir = store.root.join("artifacts");
    for file in walk_files(&artifacts_dir) {
        let rel = file
            .strip_prefix(&store.root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let known: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM artifact_metadata WHERE rel_path = ?1",
                rusqlite::params![rel],
                |row| row.get(0),
            )
            .unwrap();
        if known > 0 {
            continue;
        }
        let artifact_id = file
            .parent()
            .and_then(|parent| parent.file_name())
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        let marker = store.inflight_path(&artifact_id);
        if read_owner_pid(&marker).is_some_and(owner_alive) {
            report.protected.push(rel.clone());
            record_orphan(&connection, &rel, "final");
            continue;
        }
        let age = file_age(&file, now);
        if age >= grace {
            let target = store.root.join("quarantine").join(
                file.strip_prefix(&artifacts_dir)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "_"),
            );
            fs::rename(&file, &target).ok();
            report.final_quarantined.push(rel.clone());
            record_orphan(&connection, &rel, "final");
            resolve_orphan(&connection, &rel);
        } else {
            report.protected.push(rel.clone());
            record_orphan(&connection, &rel, "final");
        }
    }

    report
}

fn record_orphan(connection: &Connection, rel: &str, kind: &str) {
    connection
        .execute(
            "INSERT OR IGNORE INTO artifact_orphans(rel_path, kind, first_seen_at)
             VALUES(?1, ?2, datetime('now'))",
            rusqlite::params![rel, kind],
        )
        .ok();
}

fn resolve_orphan(connection: &Connection, rel: &str) {
    connection
        .execute(
            "UPDATE artifact_orphans SET resolved_at = datetime('now') WHERE rel_path = ?1",
            rusqlite::params![rel],
        )
        .ok();
}

fn file_age(path: &Path, now: SystemTime) -> Duration {
    let modified = fs::metadata(path)
        .and_then(|meta| meta.modified())
        .unwrap_or(now);
    now.duration_since(modified).unwrap_or_default()
}

fn walk_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                files.extend(walk_files(&path));
            } else if path.is_file() {
                files.push(path);
            }
        }
    }
    files
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn read_owner_pid(marker: &Path) -> Option<u32> {
    let text = fs::read_to_string(marker).ok()?;
    text.split_whitespace()
        .find_map(|token| token.strip_prefix("pid=").and_then(|value| value.parse().ok()))
}

#[cfg(windows)]
fn owner_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code == STILL_ACTIVE as u32
    }
}

#[cfg(not(windows))]
fn owner_alive(pid: u32) -> bool {
    let _ = pid;
    false
}
