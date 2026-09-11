//! Recovery coordinator (G02-10).
//!
//! Startup order (G02 §17): ownership → open/migrate → integrity → artifact
//! scan → load authoritative state → validate snapshots → rebuild projections
//! → open runtime READY. Recovery never replays a tool, calls a model or runs a
//! shell; it classifies durable state only.

use crate::error::AppError;
use std::sync::Arc;
use std::time::Instant;
use wind_artifacts::ArtifactStore;
use wind_contracts::Clock;
use wind_domain::CorrelationId;
use wind_session_runtime::{SessionError, SessionService, SnapshotLoad, SnapshotService};
use wind_storage::{SessionRepository, Storage, StorageError, TurnRepository};

/// Structured recovery outcome surfaced to CLI/evidence.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecoverySummary {
    pub sessions_scanned: u64,
    pub sessions_with_hold: u64,
    pub recovery_events: u64,
    pub snapshots_valid: u64,
    pub snapshots_rejected: u64,
    pub snapshots_missing: u64,
    pub projections_rebuilt: u64,
    pub events_replayed: u64,
    pub metadata_unresolved: u64,
    pub hash_mismatches: u64,
    pub orphan_artifacts: u64,
    pub temp_removed: u64,
    pub quarantined: u64,
    pub duration_ms: u64,
}

impl RecoverySummary {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "sessions_scanned": self.sessions_scanned,
            "sessions_with_hold": self.sessions_with_hold,
            "recovery_events": self.recovery_events,
            "snapshots_valid": self.snapshots_valid,
            "snapshots_rejected": self.snapshots_rejected,
            "snapshots_missing": self.snapshots_missing,
            "projections_rebuilt": self.projections_rebuilt,
            "events_replayed": self.events_replayed,
            "metadata_unresolved": self.metadata_unresolved,
            "hash_mismatches": self.hash_mismatches,
            "orphan_artifacts": self.orphan_artifacts,
            "temp_removed": self.temp_removed,
            "quarantined": self.quarantined,
            "duration_ms": self.duration_ms,
        })
    }
}

pub struct RecoveryCoordinator;

impl RecoveryCoordinator {
    pub fn run(
        storage: &Arc<Storage>,
        sessions: &SessionService,
        snapshots: &SnapshotService,
        artifacts: &ArtifactStore,
        clock: &Arc<dyn Clock>,
        correlation_id: &CorrelationId,
    ) -> Result<RecoverySummary, AppError> {
        let started = Instant::now();
        let mut summary = RecoverySummary::default();
        tracing::info!(
            component = "wind-app",
            event = "recovery.started",
            recovery_stage = "startup",
            "recovery started"
        );

        // 1. Incomplete artifact scan (safe cleanup with ownership markers).
        let scan = artifacts.scan_orphans()?;
        summary.metadata_unresolved = scan.metadata_unresolved.len() as u64;
        summary.hash_mismatches = scan.hash_mismatches.len() as u64;
        summary.orphan_artifacts = scan.unresolved_orphans;
        summary.temp_removed = scan.temp_removed.len() as u64;
        summary.quarantined = scan.final_quarantined.len() as u64;
        if summary.metadata_unresolved > 0 || summary.hash_mismatches > 0 {
            tracing::error!(
                component = "wind-app",
                event = "recovery.integrity_warning",
                metadata_unresolved = summary.metadata_unresolved,
                hash_mismatches = summary.hash_mismatches,
                "artifact metadata does not resolve; metadata is not reported healthy"
            );
        }

        // 2. Load authoritative non-terminal state.
        let nonterminal = storage.read(|conn| SessionRepository.list_nonterminal(conn))?;
        summary.sessions_scanned = nonterminal.len() as u64;

        for session in &nonterminal {
            // 3. Validate the derived snapshot and rebuild the projection.
            match snapshots.load_latest(&session.session_id)? {
                SnapshotLoad::Valid { .. } => summary.snapshots_valid += 1,
                SnapshotLoad::Rejected { .. } => summary.snapshots_rejected += 1,
                SnapshotLoad::Missing => summary.snapshots_missing += 1,
            }
            let projection = snapshots.projection(&session.session_id)?;
            summary.projections_rebuilt += 1;
            summary.events_replayed += projection.events_replayed;

            // 4. Mark unsafe in-flight phases; never reset task/budget state.
            let has_nonterminal_turn = {
                let session_id = session.session_id.clone();
                storage
                    .read(move |conn| TurnRepository.list_by_session(conn, &session_id))?
                    .iter()
                    .any(|turn| turn.state.is_nonterminal())
            };
            if has_nonterminal_turn {
                let session_id = session.session_id.clone();
                let correlation = correlation_id.clone();
                let sessions = sessions.clone();
                let pointer = storage.commit(move |tx| {
                    sessions
                        .mark_recovery_hold(tx, &session_id, &correlation)
                        .map_err(session_to_storage)
                })?;
                if pointer.is_some() {
                    summary.sessions_with_hold += 1;
                    summary.recovery_events += 1;
                }
            }
        }

        summary.duration_ms = started.elapsed().as_millis() as u64;
        let _ = clock.now();
        tracing::info!(
            component = "wind-app",
            event = "recovery.completed",
            recovery_stage = "startup",
            recovery_duration_ms = summary.duration_ms,
            sessions_scanned = summary.sessions_scanned,
            sessions_with_hold = summary.sessions_with_hold,
            snapshots_rejected = summary.snapshots_rejected,
            orphan_artifact_count = summary.orphan_artifacts,
            "recovery completed"
        );
        Ok(summary)
    }
}

/// Map a session service failure into a storage-layer rollback marker so the
/// writer transaction can abort and surface the original error.
pub(crate) fn session_to_storage(error: SessionError) -> StorageError {
    match error {
        SessionError::Storage(storage) => storage,
        SessionError::Domain(domain) => {
            StorageError::CommandRejected(domain.to_runtime("corr_recovery"))
        }
        SessionError::Event(event) => StorageError::Invariant(event.to_string()),
    }
}
