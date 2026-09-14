//! Derived snapshots and projection rebuild (G02-09).
//!
//! Rules:
//! * snapshots are derived data — the authoritative tables are never replaced;
//! * a corrupt/invalid snapshot is logged, ignored and rebuilt from authority;
//! * only a valid snapshot may accelerate restoration.

use crate::domain::rows::SnapshotRow;
use crate::error::SessionError;
use crate::history::{SessionProjection, SnapshotPayload, SNAPSHOT_VERSION};
use crate::ports::{SessionEventLog, SessionStore};
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use wind_kernel::{Clock, IdKind, IdSource, SessionId, SnapshotId};
use wind_platform::database::{sha256_hex, Storage, StorageError};

/// Outcome of loading the latest snapshot.
#[derive(Debug, Clone, PartialEq)]
pub enum SnapshotLoad {
    Valid {
        snapshot_id: SnapshotId,
        event_cursor: u64,
        payload: SnapshotPayload,
    },
    Rejected {
        snapshot_id: SnapshotId,
        reason: String,
    },
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotReport {
    pub snapshot_id: SnapshotId,
    pub event_cursor: u64,
    pub events_applied: u64,
    pub checksum: String,
    pub rel_path: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProjectionReport {
    pub projection: SessionProjection,
    pub snapshot_used: Option<SnapshotId>,
    pub snapshot_rejected: Option<String>,
    pub events_replayed: u64,
    pub rebuilt_from_authority: bool,
}

/// Snapshot service. Snapshot files live under `.wind/snapshots/sessions/`.
#[derive(Clone)]
pub struct SnapshotService {
    storage: Arc<Storage>,
    ids: Arc<dyn IdSource>,
    clock: Arc<dyn Clock>,
    events: Arc<dyn SessionEventLog>,
    store: Arc<dyn SessionStore>,
}

impl SnapshotService {
    pub fn new(
        storage: Arc<Storage>,
        ids: Arc<dyn IdSource>,
        clock: Arc<dyn Clock>,
        events: Arc<dyn SessionEventLog>,
        store: Arc<dyn SessionStore>,
    ) -> Self {
        Self {
            storage,
            ids,
            clock,
            events,
            store,
        }
    }

    /// Build a projection from authoritative state + events, then persist it.
    pub fn create_snapshot(&self, session_id: &SessionId) -> Result<SnapshotReport, SessionError> {
        let report = self.projection(session_id)?;
        let payload = report.projection.to_payload();
        let bytes = serde_json::to_vec_pretty(&payload)
            .map_err(|error| StorageError::Invariant(error.to_string()))?;
        let checksum = sha256_hex(&bytes);
        let event_cursor = payload.event_cursor;

        // Reuse an existing snapshot at the same cursor: snapshots are derived
        // and re-writing identical state is a no-op.
        let session = session_id.clone();
        if let Some(existing) = self
            .storage
            .read(move |conn| self.store.latest_snapshot(conn, &session))?
        {
            if existing.event_cursor == event_cursor {
                return Ok(SnapshotReport {
                    snapshot_id: existing.snapshot_id,
                    event_cursor,
                    events_applied: payload.events_applied,
                    checksum: existing.checksum,
                    rel_path: existing.rel_path,
                });
            }
        }

        let snapshot_id = SnapshotId::new(self.ids.next_id(IdKind::Snapshot))
            .map_err(|error| StorageError::Invariant(error.to_string()))?;
        let rel_path = format!(
            "snapshots/sessions/{}/{}.json",
            session_id.as_str(),
            snapshot_id.as_str()
        );
        let full_path = self.storage.paths().runtime_root().join(&rel_path);
        if let Some(parent) = full_path.parent() {
            fs::create_dir_all(parent).map_err(|error| StorageError::io(parent, error))?;
        }
        fs::write(&full_path, &bytes).map_err(|error| StorageError::io(&full_path, error))?;

        let row = SnapshotRow {
            snapshot_id: snapshot_id.clone(),
            session_id: session_id.clone(),
            snapshot_version: SNAPSHOT_VERSION,
            schema_version: wind_protocol::SCHEMA_VERSION,
            event_cursor,
            checksum: checksum.clone(),
            rel_path: rel_path.clone(),
            created_at: self.clock.now(),
        };
        let store = Arc::clone(&self.store);
        self.storage
            .commit(move |tx| store.insert_snapshot(tx, &row))?;

        tracing::info!(
            component = "wind-session",
            event = "snapshot.created",
            session_id = %session_id,
            event_sequence = event_cursor,
            "snapshot created"
        );
        Ok(SnapshotReport {
            snapshot_id,
            event_cursor,
            events_applied: payload.events_applied,
            checksum,
            rel_path,
        })
    }

    /// Load the latest snapshot, verifying version, presence and checksum.
    /// Corruption is returned as `Rejected`, never as a hard failure.
    pub fn load_latest(&self, session_id: &SessionId) -> Result<SnapshotLoad, SessionError> {
        let session = session_id.clone();
        let row = self
            .storage
            .read(move |conn| self.store.latest_snapshot(conn, &session))?;
        let Some(row) = row else {
            return Ok(SnapshotLoad::Missing);
        };
        Ok(self.validate(&row))
    }

    fn validate(&self, row: &SnapshotRow) -> SnapshotLoad {
        let reject = |reason: String| {
            tracing::warn!(
                component = "wind-session",
                event = "snapshot.rejected",
                session_id = %row.session_id,
                reason = %reason,
                "snapshot rejected; authority state remains valid"
            );
            SnapshotLoad::Rejected {
                snapshot_id: row.snapshot_id.clone(),
                reason,
            }
        };
        if row.snapshot_version != SNAPSHOT_VERSION {
            return reject(format!(
                "unsupported snapshot_version {}",
                row.snapshot_version
            ));
        }
        if row.schema_version != wind_protocol::SCHEMA_VERSION {
            return reject(format!("unsupported schema_version {}", row.schema_version));
        }
        let path = self.storage.paths().runtime_root().join(&row.rel_path);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => return reject(format!("snapshot file unreadable: {error}")),
        };
        let actual = sha256_hex(&bytes);
        if actual != row.checksum {
            return reject("snapshot checksum mismatch".to_string());
        }
        let payload: SnapshotPayload = match serde_json::from_slice(&bytes) {
            Ok(payload) => payload,
            Err(error) => return reject(format!("snapshot payload is invalid JSON: {error}")),
        };
        if payload.session_id != row.session_id || payload.event_cursor != row.event_cursor {
            return reject("snapshot payload does not match its metadata".to_string());
        }
        if payload.snapshot_version != SNAPSHOT_VERSION {
            return reject("snapshot payload version mismatch".to_string());
        }
        SnapshotLoad::Valid {
            snapshot_id: row.snapshot_id.clone(),
            event_cursor: row.event_cursor,
            payload,
        }
    }

    /// Rebuild the read model: use the latest valid snapshot, replay durable
    /// events after its cursor and dedup duplicate deliveries.
    pub fn projection(&self, session_id: &SessionId) -> Result<ProjectionReport, SessionError> {
        let session = session_id.clone();
        let row = self
            .storage
            .read(move |conn| self.store.get_session(conn, &session))?
            .ok_or_else(|| StorageError::NotFound {
                kind: "session",
                id: session_id.to_string(),
            })?;

        let (mut projection, snapshot_used, snapshot_rejected, rebuilt) =
            match self.load_latest(session_id)? {
                SnapshotLoad::Valid {
                    snapshot_id,
                    payload,
                    ..
                } => (
                    SessionProjection::from_payload(&payload),
                    Some(snapshot_id),
                    None,
                    false,
                ),
                SnapshotLoad::Rejected {
                    snapshot_id,
                    reason,
                } => (
                    SessionProjection::new(row.session_id.clone(), row.state, row.revision),
                    None,
                    Some(format!("{}: {reason}", snapshot_id)),
                    true,
                ),
                SnapshotLoad::Missing => (
                    SessionProjection::new(row.session_id.clone(), row.state, row.revision),
                    None,
                    None,
                    true,
                ),
            };
        projection.revision = row.revision;

        let mut events_replayed = 0;
        let mut cursor = projection.last_sequence;
        loop {
            let batch = self.events.read_after(session_id, cursor, 1_000)?;
            if batch.is_empty() {
                break;
            }
            for event in &batch {
                if projection.apply(event) {
                    events_replayed += 1;
                }
            }
            cursor = batch
                .last()
                .and_then(|event| event.sequence)
                .unwrap_or(cursor);
            if batch.len() < 1_000 {
                break;
            }
        }

        Ok(ProjectionReport {
            projection,
            snapshot_used,
            snapshot_rejected,
            events_replayed,
            rebuilt_from_authority: rebuilt,
        })
    }

    /// File path of the snapshots root (diagnostics).
    pub fn snapshots_root(&self) -> PathBuf {
        self.storage.paths().snapshots_dir()
    }

    /// Structured diagnostics for `doctor`.
    pub fn summary_json(&self, session_id: &SessionId) -> Result<serde_json::Value, SessionError> {
        let load = self.load_latest(session_id)?;
        Ok(match load {
            SnapshotLoad::Valid {
                snapshot_id,
                event_cursor,
                ..
            } => json!({
                "status": "valid",
                "snapshot_id": snapshot_id.as_str(),
                "event_cursor": event_cursor,
            }),
            SnapshotLoad::Rejected {
                snapshot_id,
                reason,
            } => json!({
                "status": "rejected",
                "snapshot_id": snapshot_id.as_str(),
                "reason": reason,
            }),
            SnapshotLoad::Missing => json!({ "status": "missing" }),
        })
    }
}
