//! Artifact store (G02-08, ADR-005): atomic finalize, metadata last and
//! orphan reconciliation.
//!
//! Commit order: `temp write -> flush/fsync -> atomic rename -> metadata
//! transaction -> commit`. Metadata is the final step, so it can never point at
//! an unfinished file. The reverse failure (file finalized, metadata missing)
//! is reconciled by the scanner, which never deletes an active finalize.

use crate::filesystem::error::ArtifactError;
use crate::messaging::EventStore;
use crate::persistence::{ArtifactOrphanRepository, ArtifactRepository, ArtifactRow};
use serde_json::{json, Map};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use wind_kernel::{
    ArtifactId, Clock, CorrelationId, IdKind, IdSource, SessionId, Timestamp, TurnId,
};
use wind_platform::database::{Storage, StorageError, WriteTx};
use wind_platform::filesystem::{ensure_space, OsSpaceProbe, SpaceProbe, DEFAULT_MIN_FREE_BYTES};
use wind_platform::messaging::EventBus;
use wind_platform::os::process_alive;

/// Request to finalize one artifact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteRequest {
    pub session_id: SessionId,
    pub turn_id: Option<TurnId>,
    pub kind: String,
    pub mime_type: Option<String>,
    pub provenance: Option<String>,
    pub correlation_id: CorrelationId,
    pub bytes: Vec<u8>,
}

/// Finalized artifact descriptor.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ArtifactView {
    pub artifact_id: ArtifactId,
    pub session_id: Option<SessionId>,
    pub storage_key: String,
    pub size: u64,
    pub content_hash: String,
    pub mime_type: Option<String>,
    pub status: String,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ArtifactInspection {
    pub artifact_id: ArtifactId,
    pub storage_key: String,
    pub expected_size: u64,
    pub expected_hash: String,
    pub file_present: bool,
    pub size_ok: bool,
    pub hash_ok: bool,
}

impl ArtifactInspection {
    pub fn is_healthy(&self) -> bool {
        self.file_present && self.size_ok && self.hash_ok
    }
}

/// Scanner report (G02-08/§Crash Group B).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrphanScanReport {
    /// Metadata rows whose file is missing — integrity errors, never healthy.
    pub metadata_unresolved: Vec<String>,
    pub hash_mismatches: Vec<String>,
    /// Files protected because their owner is alive or grace has not elapsed.
    pub protected: Vec<String>,
    pub temp_removed: Vec<String>,
    pub final_quarantined: Vec<String>,
    pub unresolved_orphans: u64,
}

pub struct ArtifactStore {
    storage: Arc<Storage>,
    ids: Arc<dyn IdSource>,
    clock: Arc<dyn Clock>,
    events: EventStore,
    bus: Arc<EventBus>,
    grace: Duration,
    space_probe: Arc<dyn SpaceProbe>,
    min_free_bytes: u64,
}

impl ArtifactStore {
    pub fn new(
        storage: Arc<Storage>,
        ids: Arc<dyn IdSource>,
        clock: Arc<dyn Clock>,
        events: EventStore,
        bus: Arc<EventBus>,
        grace: Duration,
    ) -> Self {
        Self {
            storage,
            ids,
            clock,
            events,
            bus,
            grace,
            space_probe: Arc::new(OsSpaceProbe),
            min_free_bytes: DEFAULT_MIN_FREE_BYTES,
        }
    }

    /// WA01 B07: inject the free-space probe (tests use a deterministic one).
    pub fn with_space_probe(mut self, probe: Arc<dyn SpaceProbe>) -> Self {
        self.space_probe = probe;
        self
    }

    /// WA01 B07: free-space floor kept untouched by artifact writes.
    pub fn with_min_free_bytes(mut self, min_free_bytes: u64) -> Self {
        self.min_free_bytes = min_free_bytes;
        self
    }

    pub fn min_free_bytes(&self) -> u64 {
        self.min_free_bytes
    }

    pub fn storage_key(artifact_id: &ArtifactId) -> String {
        let id = artifact_id.as_str();
        let prefix = &id[..2.min(id.len())];
        format!("artifacts/{prefix}/{id}/artifact.bin")
    }

    fn temp_path(&self, artifact_id: &ArtifactId) -> PathBuf {
        self.storage
            .paths()
            .tmp_dir()
            .join(format!("{}.tmp", artifact_id.as_str()))
    }

    fn inflight_path(&self, artifact_id: &ArtifactId) -> PathBuf {
        self.storage
            .paths()
            .tmp_dir()
            .join(format!("{}.tmp.inflight", artifact_id.as_str()))
    }

    /// Finalize an artifact and commit its metadata + durable event.
    pub fn write(&self, request: WriteRequest) -> Result<ArtifactView, ArtifactError> {
        let artifact_id = ArtifactId::new(self.ids.next_id(IdKind::Artifact))
            .map_err(|error| ArtifactError::Integrity(error.to_string()))?;
        let storage_key = Self::storage_key(&artifact_id);
        let final_path = self.storage.paths().runtime_root().join(&storage_key);
        let temp_path = self.temp_path(&artifact_id);
        let inflight_path = self.inflight_path(&artifact_id);

        // WA01 B07: admission before any temp file exists. A volume that cannot
        // be measured is not blocked here; a short write still maps to the
        // same typed out-of-space failure below.
        ensure_space(
            self.space_probe.as_ref(),
            &self.storage.paths().tmp_dir(),
            request.bytes.len() as u64,
            self.min_free_bytes,
        )?;

        self.create_temp(&temp_path)?;
        self.write_inflight_marker(&inflight_path)?;
        wind_platform::database::crash_if(wind_platform::database::FaultPoint::AfterArtifactTemp);
        self.write_bytes(&temp_path, &request.bytes)?;
        wind_platform::database::crash_if(wind_platform::database::FaultPoint::AfterArtifactWrite);
        self.finalize_file(&temp_path, &final_path)?;
        wind_platform::database::crash_if(wind_platform::database::FaultPoint::AfterArtifactRename);

        let started = std::time::Instant::now();
        let content_hash = wind_platform::database::sha256_hex(&request.bytes);
        let size = request.bytes.len() as u64;
        let created_at = self.clock.now();
        let row = ArtifactRow {
            artifact_id: artifact_id.clone(),
            session_id: Some(request.session_id.clone()),
            turn_id: request.turn_id.clone(),
            kind: request.kind.clone(),
            storage_key: storage_key.clone(),
            size,
            content_hash: content_hash.clone(),
            mime_type: request.mime_type.clone(),
            status: "FINALIZED".to_string(),
            provenance: request.provenance.clone(),
            created_at,
        };
        let event_row = row.clone();
        let correlation = request.correlation_id.clone();
        let events = self.events.clone();
        let pointer = self.storage.commit(move |tx: &WriteTx<'_>| {
            ArtifactRepository.insert(tx, &row)?;
            let payload = Map::from_iter([
                (
                    "artifact_id".to_string(),
                    json!(event_row.artifact_id.as_str()),
                ),
                ("storage_key".to_string(), json!(event_row.storage_key)),
                ("size".to_string(), json!(event_row.size)),
                ("content_hash".to_string(), json!(event_row.content_hash)),
                ("kind".to_string(), json!(event_row.kind)),
            ]);
            let draft = events
                .draft(
                    "artifact.created",
                    &event_row.session_id.clone().unwrap(),
                    &correlation,
                    payload,
                )
                .map_err(|error| StorageError::Invariant(error.to_string()))?;
            let pointer = events
                .append(tx, draft)
                .map_err(|error| StorageError::Invariant(error.to_string()))?;
            Ok(pointer)
        })?;

        // Metadata committed: the marker can be removed and the event published.
        let _ = fs::remove_file(&inflight_path);
        self.bus.publish(std::slice::from_ref(&pointer));
        tracing::info!(
            component = "wind-artifacts",
            event = "artifact.finalized",
            artifact_id = %artifact_id,
            session_id = %request.session_id,
            artifact_finalize_latency_us = started.elapsed().as_micros() as u64,
            "artifact finalized"
        );
        Ok(ArtifactView {
            artifact_id,
            session_id: Some(request.session_id),
            storage_key,
            size,
            content_hash,
            mime_type: request.mime_type,
            status: "FINALIZED".to_string(),
            created_at,
        })
    }

    fn write_inflight_marker(&self, path: &Path) -> Result<(), ArtifactError> {
        let mut file = File::create(path).map_err(|error| io_error(path, error))?;
        writeln!(file, "pid={} started={}", std::process::id(), unix_now())
            .map_err(|error| io_error(path, error))?;
        file.sync_all().map_err(|error| io_error(path, error))
    }

    fn create_temp(&self, path: &Path) -> Result<(), ArtifactError> {
        File::create(path).map_err(|error| io_error(path, error))?;
        Ok(())
    }

    fn write_bytes(&self, path: &Path, bytes: &[u8]) -> Result<(), ArtifactError> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(path)
            .map_err(|error| io_error(path, error))?;
        file.write_all(bytes)
            .map_err(|error| io_error(path, error))?;
        file.flush().map_err(|error| io_error(path, error))?;
        // Durable bytes before metadata (ADR-005).
        file.sync_all().map_err(|error| io_error(path, error))
    }

    fn finalize_file(&self, temp: &Path, final_path: &Path) -> Result<(), ArtifactError> {
        let Some(parent) = final_path.parent() else {
            return Err(ArtifactError::Integrity(format!(
                "final artifact path has no parent: {}",
                final_path.display()
            )));
        };
        fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
        if !same_volume(temp, final_path) {
            return Err(ArtifactError::Integrity(
                "artifact temp and final paths are on different volumes; rename is not atomic"
                    .to_string(),
            ));
        }
        fs::rename(temp, final_path).map_err(|error| {
            if is_storage_full(&error) {
                ArtifactError::InsufficientSpace {
                    path: final_path.display().to_string(),
                    reason: format!("atomic rename failed: {error}"),
                }
            } else {
                ArtifactError::io(
                    final_path.display(),
                    format!("atomic rename failed: {error}"),
                )
            }
        })
    }

    /// Inspect metadata + bytes; a missing/corrupt file is an integrity error.
    pub fn inspect(&self, artifact_id: &ArtifactId) -> Result<ArtifactInspection, ArtifactError> {
        let id = artifact_id.clone();
        let row = self
            .storage
            .read(move |conn| ArtifactRepository.get(conn, &id))?
            .ok_or_else(|| ArtifactError::NotFound(artifact_id.to_string()))?;
        let path = self.storage.paths().runtime_root().join(&row.storage_key);
        let file_present = path.is_file();
        let (size_ok, hash_ok) = if file_present {
            let bytes =
                fs::read(&path).map_err(|error| ArtifactError::io(path.display(), error))?;
            (
                bytes.len() as u64 == row.size,
                wind_platform::database::sha256_hex(&bytes) == row.content_hash,
            )
        } else {
            (false, false)
        };
        Ok(ArtifactInspection {
            artifact_id: row.artifact_id,
            storage_key: row.storage_key,
            expected_size: row.size,
            expected_hash: row.content_hash,
            file_present,
            size_ok,
            hash_ok,
        })
    }

    pub fn list_for_session(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<ArtifactRow>, ArtifactError> {
        let session = session_id.clone();
        self.storage
            .read(move |conn| ArtifactRepository.list_by_session(conn, &session))
            .map_err(ArtifactError::from)
    }

    /// Reconcile incomplete artifacts. Owner-liveness and a grace interval
    /// protect active finalizes; finalized orphans are quarantined, not lost.
    pub fn scan_orphans(&self) -> Result<OrphanScanReport, ArtifactError> {
        let mut report = OrphanScanReport::default();
        let root = self.storage.paths().runtime_root().to_path_buf();
        let now = SystemTime::now();

        let rows = self
            .storage
            .read(|conn| ArtifactRepository.list_all(conn))?;
        for row in &rows {
            let path = root.join(&row.storage_key);
            if !path.is_file() {
                report.metadata_unresolved.push(row.storage_key.clone());
                continue;
            }
            let bytes =
                fs::read(&path).map_err(|error| ArtifactError::io(path.display(), error))?;
            if bytes.len() as u64 != row.size
                || wind_platform::database::sha256_hex(&bytes) != row.content_hash
            {
                report.hash_mismatches.push(row.storage_key.clone());
            }
        }

        let mut ledger: Vec<(String, String, bool)> = Vec::new();

        // Temp files: remove when the owner is dead and grace elapsed.
        let tmp_dir = self.storage.paths().tmp_dir();
        if let Ok(entries) = fs::read_dir(&tmp_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let file_name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                if file_name.ends_with(".inflight") {
                    continue;
                }
                let rel = relative_key(&root, &path);
                let artifact_token = file_name.strip_suffix(".tmp").unwrap_or(&file_name);
                let marker = tmp_dir.join(format!("{artifact_token}.tmp.inflight"));
                let owner_alive = read_owner_pid(&marker).is_some_and(process_alive);
                let age = file_age(&path, now);
                if owner_alive || age < self.grace {
                    report.protected.push(rel.clone());
                    ledger.push((rel, "temp".to_string(), false));
                    continue;
                }
                let _ = fs::remove_file(&path);
                let _ = fs::remove_file(&marker);
                report.temp_removed.push(rel.clone());
                ledger.push((rel, "temp".to_string(), true));
            }
        }

        // Final files without metadata: quarantine after grace.
        let metadata: std::collections::BTreeSet<String> =
            rows.iter().map(|row| row.storage_key.clone()).collect();
        let artifacts_dir = self.storage.paths().artifacts_dir();
        for file in walk_files(&artifacts_dir) {
            let rel = relative_key(&root, &file);
            if metadata.contains(&rel) {
                continue;
            }
            let artifact_token = file
                .parent()
                .and_then(|parent| parent.file_name())
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default();
            let marker = tmp_dir.join(format!("{artifact_token}.tmp.inflight"));
            if read_owner_pid(&marker).is_some_and(process_alive) {
                report.protected.push(rel.clone());
                ledger.push((rel, "final".to_string(), false));
                continue;
            }
            if file_age(&file, now) >= self.grace {
                let target = quarantine_target(&self.storage.paths().quarantine_dir(), &rel);
                if let Some(parent) = target.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                match fs::rename(&file, &target) {
                    Ok(()) => {
                        report.final_quarantined.push(rel.clone());
                        ledger.push((rel, "final".to_string(), true));
                    }
                    Err(error) => {
                        tracing::warn!(
                            component = "wind-artifacts",
                            event = "orphan.quarantine_failed",
                            rel_path = %rel,
                            reason = %error,
                            "could not quarantine orphan artifact"
                        );
                        report.protected.push(rel.clone());
                        ledger.push((rel, "final".to_string(), false));
                    }
                }
            } else {
                report.protected.push(rel.clone());
                ledger.push((rel, "final".to_string(), false));
            }
        }

        if !ledger.is_empty() {
            let now_ts = self.clock.now();
            self.storage.commit(move |tx| {
                for (rel, kind, resolved) in &ledger {
                    ArtifactOrphanRepository.record(tx, rel, kind, now_ts)?;
                    if *resolved {
                        ArtifactOrphanRepository.resolve(tx, rel, now_ts)?;
                    }
                }
                Ok(())
            })?;
        }
        report.unresolved_orphans = self
            .storage
            .read(|conn| ArtifactOrphanRepository.unresolved_count(conn))?;
        tracing::info!(
            component = "wind-artifacts",
            event = "artifact.scan.completed",
            orphan_artifact_count = report.unresolved_orphans,
            temp_removed = report.temp_removed.len() as u64,
            final_quarantined = report.final_quarantined.len() as u64,
            "artifact orphan scan completed"
        );
        Ok(report)
    }
}

fn relative_key(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn quarantine_target(quarantine_dir: &Path, rel: &str) -> PathBuf {
    quarantine_dir.join(rel.replace('/', "_"))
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

fn file_age(path: &Path, now: SystemTime) -> Duration {
    let modified = fs::metadata(path)
        .and_then(|meta| meta.modified())
        .unwrap_or(now);
    now.duration_since(modified).unwrap_or_default()
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// WA01 B07: a full volume is a typed, finite failure — never a generic IO
/// error and never a retry signal.
fn io_error(path: &Path, error: std::io::Error) -> ArtifactError {
    if is_storage_full(&error) {
        return ArtifactError::InsufficientSpace {
            path: path.display().to_string(),
            reason: format!("filesystem reported out of space: {error}"),
        };
    }
    ArtifactError::Io {
        path: path.display().to_string(),
        reason: error.to_string(),
    }
}

fn is_storage_full(error: &std::io::Error) -> bool {
    if error.kind() == std::io::ErrorKind::StorageFull {
        return true;
    }
    // ERROR_DISK_FULL (112) and ENOSPC (28) in case the kind is not mapped.
    matches!(error.raw_os_error(), Some(112) | Some(28))
}

fn read_owner_pid(marker: &Path) -> Option<u32> {
    let text = fs::read_to_string(marker).ok()?;
    text.split_whitespace().find_map(|token| {
        token
            .strip_prefix("pid=")
            .and_then(|value| value.parse().ok())
    })
}

fn same_volume(a: &Path, b: &Path) -> bool {
    // Compare canonicalized volume prefixes; different volumes cannot rename.
    let left = a.canonicalize().unwrap_or_else(|_| a.to_path_buf());
    let right = b
        .parent()
        .and_then(|parent| parent.canonicalize().ok())
        .map(|parent| parent.join(b.file_name().unwrap_or_default()))
        .unwrap_or_else(|| b.to_path_buf());
    let left_root = left.components().next();
    let right_root = right.components().next();
    left_root == right_root
}
