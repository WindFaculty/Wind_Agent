//! Recovery coordinator (G02-10, P07).
//!
//! Startup order (G02 §17): ownership → open/migrate → integrity → artifact
//! scan → load authoritative state → validate snapshots → rebuild projections
//! → open runtime READY. Recovery never replays a tool, calls a model or runs a
//! shell; it classifies durable state only.
//!
//! Session recovery (authoritative session state, snapshot validation,
//! projection rebuild, `RECOVERY_HOLD`) is owned by `wind-session`; this
//! coordinator composes it with artifact recovery and reports one summary.

use crate::bootstrap::error::AppError;
use std::sync::Arc;
use std::time::Instant;
use wind_adapters::filesystem::ArtifactStore;
use wind_adapters::persistence::{ToolOperationRepository, TurnRepository as StorageTurns};
use wind_agent::{AgentRuntime, TurnPhase, TurnState};
use wind_kernel::Clock;
use wind_kernel::CorrelationId;
use wind_platform::database::Storage;
use wind_session::recovery::SessionRecovery;
use wind_session::{SessionService, SnapshotService};
use wind_tooling::ToolOperationState;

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

/// WA01 B03: outcome of classifying held turns at startup.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnRecoveryReport {
    pub held_turns: u64,
    /// Held turns with no unresolved effect: resumable by a same-key retry.
    pub resumable_turns: u64,
    /// Held turns finalized as FAILED because an effect may exist.
    pub failed_turns: u64,
}

/// WA01 B03: a held turn must never stay non-terminal without a path forward.
///
/// At startup, after tool reconciliation, every held turn is classified:
///
/// * no operation may have an unresolved external effect -> the turn stays
///   held and a same-key retry can resume it (WA01 B02);
/// * an operation is `DISPATCHING`/`DISPATCHED`/`OUTCOME_UNKNOWN` -> the turn
///   is finalized as `FAILED` with the unresolved operation named. The
///   operation itself stays `OUTCOME_UNKNOWN` for reconciliation; nothing is
///   replayed.
pub(crate) fn classify_held_turns(
    storage: &Arc<Storage>,
    agent: &AgentRuntime,
    correlation_id: &CorrelationId,
) -> Result<TurnRecoveryReport, AppError> {
    let turns = storage.read(|conn| StorageTurns.list_nonterminal(conn))?;
    let mut report = TurnRecoveryReport::default();
    for turn in turns {
        if turn.execution_phase != Some(TurnPhase::RecoveryHold) {
            continue;
        }
        report.held_turns += 1;
        let id = turn.turn_id.clone();
        let operations =
            storage.read(move |conn| ToolOperationRepository.list_by_turn(conn, &id))?;
        let blocker = operations
            .iter()
            .find(|operation| operation_blocks_resume(operation.state));
        match blocker {
            Some(operation) => {
                let reason = format!(
                    "recovery: unresolved external effect for operation {} ({}); replay forbidden",
                    operation.operation_id,
                    operation.state.as_str()
                );
                if agent.finalize_turn(
                    &turn.turn_id,
                    TurnState::Failed,
                    Some(&reason),
                    correlation_id,
                )? {
                    report.failed_turns += 1;
                }
            }
            None => report.resumable_turns += 1,
        }
    }
    Ok(report)
}

/// One authority for the states that block a resume: an operation that may
/// have reached a side effect must never re-enter the model loop unreconciled.
pub(crate) fn operation_blocks_resume(state: ToolOperationState) -> bool {
    matches!(
        state,
        ToolOperationState::Dispatching
            | ToolOperationState::Dispatched
            | ToolOperationState::OutcomeUnknown
    )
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

        // 2. Session state recovery (owns snapshot validation, projection
        // rebuild and RECOVERY_HOLD marking).
        let sessions_report =
            SessionRecovery::recover(storage, sessions, snapshots, correlation_id)?;
        summary.sessions_scanned = sessions_report.sessions_scanned;
        summary.sessions_with_hold = sessions_report.sessions_with_hold;
        summary.recovery_events = sessions_report.recovery_events;
        summary.snapshots_valid = sessions_report.snapshots_valid;
        summary.snapshots_rejected = sessions_report.snapshots_rejected;
        summary.snapshots_missing = sessions_report.snapshots_missing;
        summary.projections_rebuilt = sessions_report.projections_rebuilt;
        summary.events_replayed = sessions_report.events_replayed;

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
