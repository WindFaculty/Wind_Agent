//! Session-scoped recovery coordinator.

use crate::error::SessionError;
use crate::history::{SnapshotLoad, SnapshotService};
use crate::lifecycle::SessionService;
use std::sync::Arc;
use wind_domain::CorrelationId;
use wind_storage::{SessionRepository, Storage, TurnRepository};

/// Counters produced by session recovery; the composition root merges them
/// with artifact recovery counters into its own startup summary.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionRecoveryReport {
    pub sessions_scanned: u64,
    pub sessions_with_hold: u64,
    pub recovery_events: u64,
    pub snapshots_valid: u64,
    pub snapshots_rejected: u64,
    pub snapshots_missing: u64,
    pub projections_rebuilt: u64,
    pub events_replayed: u64,
}

/// Session recovery coordinator.
pub struct SessionRecovery;

impl SessionRecovery {
    /// Recover durable session state. Snapshots are validated (never trusted
    /// blindly), projections are rebuilt from authority and non-terminal turns
    /// are marked `RECOVERY_HOLD` with a durable event.
    pub fn recover(
        storage: &Arc<Storage>,
        sessions: &SessionService,
        snapshots: &SnapshotService,
        correlation_id: &CorrelationId,
    ) -> Result<SessionRecoveryReport, SessionError> {
        let mut report = SessionRecoveryReport::default();

        // 1. Load authoritative non-terminal state.
        let nonterminal = storage.read(|conn| SessionRepository.list_nonterminal(conn))?;
        report.sessions_scanned = nonterminal.len() as u64;

        for session in &nonterminal {
            // 2. Validate the derived snapshot and rebuild the projection.
            match snapshots.load_latest(&session.session_id)? {
                SnapshotLoad::Valid { .. } => report.snapshots_valid += 1,
                SnapshotLoad::Rejected { .. } => report.snapshots_rejected += 1,
                SnapshotLoad::Missing => report.snapshots_missing += 1,
            }
            let projection = snapshots.projection(&session.session_id)?;
            report.projections_rebuilt += 1;
            report.events_replayed += projection.events_replayed;

            // 3. Mark unsafe in-flight phases; never reset task/budget state.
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
                        .map_err(SessionError::into_storage_error)
                })?;
                if pointer.is_some() {
                    report.sessions_with_hold += 1;
                    report.recovery_events += 1;
                }
            }
        }

        Ok(report)
    }
}
