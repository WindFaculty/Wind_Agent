//! Session-scoped recovery coordinator.

use crate::error::SessionError;
use crate::history::SnapshotService;
use crate::lifecycle::SessionService;
use std::sync::Arc;
use wind_kernel::CorrelationId;
use wind_platform::database::Storage;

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
    /// Sessions whose rebuilt projection disagrees with the authoritative row
    /// state. The event log and the row have drifted apart, which is invisible
    /// everywhere else in the system. Additive: older consumers that build this
    /// report with `Default` are unaffected.
    pub projection_state_mismatches: u64,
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

        // 1. Load authoritative non-terminal state through the service, not by
        //    reaching past it into the store — one reader, one owner.
        let nonterminal = sessions.nonterminal_sessions()?;
        report.sessions_scanned = nonterminal.len() as u64;

        for session in &nonterminal {
            // 2. Validate the derived snapshot and rebuild the projection.
            //
            //    `projection` already loads and validates the latest snapshot
            //    internally, so calling `load_latest` here as well used to
            //    read and hash-check the same file twice per session and threw
            //    one answer away. The classification is recoverable from the
            //    report it hands back, so read it once and use it.
            let projection = snapshots.projection(&session.session_id)?;
            match (&projection.snapshot_used, &projection.snapshot_rejected) {
                (Some(_), _) => report.snapshots_valid += 1,
                (_, Some(_)) => report.snapshots_rejected += 1,
                (None, None) => report.snapshots_missing += 1,
            }
            report.projections_rebuilt += 1;
            report.events_replayed += projection.events_replayed;

            // 3. Compare the replayed projection against the authoritative row.
            // The row stays authority (see `history::snapshot`), so a
            // disagreement is reported and logged, never acted on: recovery
            // classifies, it does not repair.
            if projection.projection.state != session.state {
                report.projection_state_mismatches += 1;
                tracing::error!(
                    component = "wind-session",
                    event = "recovery.projection_state_mismatch",
                    session_id = %session.session_id,
                    row_state = %session.state,
                    projected_state = %projection.projection.state,
                    "replayed projection disagrees with the authoritative session row; \
                     the event log and the row have drifted"
                );
            }

            // 4. Mark unsafe in-flight phases; never reset task/budget state.
            let has_nonterminal_turn = {
                let session_id = session.session_id.clone();
                storage
                    .read(move |conn| sessions.store.list_turns(conn, &session_id))?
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
