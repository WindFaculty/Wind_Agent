//! Approval service (G04-09): create, decide, expire, redeem.
//!
//! Redemption happens inside the caller's transaction (`vet_in_tx`) so the
//! one-shot consumption and the dispatch marker commit atomically. The service
//! has no executor reference and no way to run a tool.

use crate::approval::contract::{ApprovalDecision, ApprovalRequest};
use crate::approval::error::ApprovalError;
use std::sync::Arc;
use wind_domain::ApprovalState;
use wind_kernel::{Clock, IdKind, IdSource, OperationId, PrincipalId, Timestamp};
use wind_storage::{
    ApprovalDecisionRepository, ApprovalDecisionRow, ApprovalRequestRepository, ApprovalRequestRow,
    Storage, WriteTx,
};
use wind_tooling::domain::ToolOperation;

/// Approval runtime bound to one storage root.
#[derive(Clone)]
pub struct ApprovalService {
    storage: Arc<Storage>,
    ids: Arc<dyn IdSource>,
    clock: Arc<dyn Clock>,
}

impl ApprovalService {
    pub fn new(storage: Arc<Storage>, ids: Arc<dyn IdSource>, clock: Arc<dyn Clock>) -> Self {
        Self {
            storage,
            ids,
            clock,
        }
    }

    /// Create (or return the existing pending) request for one operation.
    pub fn create_request(
        &self,
        operation: &ToolOperation,
        scope: &str,
        ttl_seconds: i64,
    ) -> Result<ApprovalRequestRow, ApprovalError> {
        if ttl_seconds <= 0 {
            return Err(ApprovalError::Conflict(
                "approval ttl must be positive".to_string(),
            ));
        }
        let operation_id = operation.operation_id.clone();
        let tool_id = operation.tool_id.clone();
        let tool_version = operation.tool_version;
        let arguments_hash = operation.arguments_hash.clone();
        let principal_id = operation.principal_id.clone();
        let workspace_id = operation.workspace_id.clone();
        let scope = scope.to_string();
        let ids = Arc::clone(&self.ids);
        let clock = Arc::clone(&self.clock);
        let approval_id = self.next_approval_id()?;
        let now = self.clock.now();
        let expires_at = now
            .plus_seconds(ttl_seconds)
            .ok_or_else(|| ApprovalError::Conflict("approval expiry overflow".to_string()))?;
        let row = self.storage.commit(move |tx| {
            if let Some(existing) =
                ApprovalRequestRepository.latest_for_operation(&tx.as_read(), &operation_id)?
            {
                if existing.state == ApprovalState::Pending {
                    return Ok(existing);
                }
            }
            let row = ApprovalRequestRow {
                approval_id: approval_id.clone(),
                operation_id: operation_id.clone(),
                tool_id: tool_id.clone(),
                tool_version,
                arguments_hash: arguments_hash.clone(),
                principal_id: principal_id.clone(),
                workspace_id: workspace_id.clone(),
                scope: scope.clone(),
                state: ApprovalState::Pending,
                created_at: now,
                expires_at,
                resolved_at: None,
            };
            ApprovalRequestRepository.insert(tx, &row)?;
            Ok(row)
        })?;
        let _ = ids;
        let _ = clock;
        tracing::info!(
            component = "wind-security",
            event = "approval.requested",
            approval_id = %row.approval_id,
            operation_id = %row.operation_id,
            tool_id = %row.tool_id
        );
        Ok(row)
    }

    /// Record a decision. Concurrent decisions race on the CAS transition:
    /// exactly one wins.
    pub fn decide(
        &self,
        approval_id: &str,
        principal_id: &PrincipalId,
        approved: bool,
        reason: Option<&str>,
    ) -> Result<ApprovalDecisionRow, ApprovalError> {
        let now = self.clock.now();
        // Phase 1: typed validation against the authoritative read.
        let request = self
            .get(approval_id)?
            .ok_or_else(|| ApprovalError::NotFound(approval_id.to_string()))?;
        if request.state != ApprovalState::Pending {
            return Err(ApprovalError::WrongState {
                expected: ApprovalState::Pending.as_str().to_string(),
                actual: request.state.as_str().to_string(),
            });
        }
        if request.expires_at <= now {
            let id = approval_id.to_string();
            let _ = self.storage.commit(move |tx| {
                ApprovalRequestRepository.transition(
                    tx,
                    &id,
                    ApprovalState::Pending,
                    ApprovalState::Expired,
                    now,
                )
            });
            return Err(ApprovalError::Expired {
                expired_at: request.expires_at.to_rfc3339_utc(),
            });
        }
        if request.principal_id != *principal_id {
            return Err(ApprovalError::Mismatch(
                "decision principal does not own the request".to_string(),
            ));
        }

        // Phase 2: atomic CAS + decision insert.
        let decision_id = self.next_decision_id()?;
        let approval = approval_id.to_string();
        let principal = principal_id.clone();
        let reason = reason.map(str::to_string);
        let operation_id = request.operation_id.clone();
        let row = self.storage.commit(move |tx| {
            let target = if approved {
                ApprovalState::Approved
            } else {
                ApprovalState::Denied
            };
            let won = ApprovalRequestRepository.transition(
                tx,
                &approval,
                ApprovalState::Pending,
                target,
                now,
            )?;
            if !won {
                return Err(wind_storage::StorageError::Constraint(
                    "approval transition lost".to_string(),
                ));
            }
            if !approved {
                // A denied operation is terminal: it can never be resumed or
                // executed later, even by an old resume request.
                wind_storage::ToolOperationRepository.transition(
                    tx,
                    &operation_id,
                    wind_domain::ToolOperationState::WaitingApproval,
                    wind_domain::ToolOperationState::Denied,
                    now,
                )?;
            }
            let decision = ApprovalDecisionRow {
                decision_id: decision_id.clone(),
                approval_id: approval.clone(),
                approved,
                principal_id: principal.clone(),
                reason: reason.clone(),
                decided_at: now,
                consumed_at: None,
            };
            ApprovalDecisionRepository.insert(tx, &decision)?;
            Ok(decision)
        });
        match row {
            Ok(decision) => {
                tracing::info!(
                    component = "wind-security",
                    event = "approval.decided",
                    approval_id = %approval_id,
                    approved,
                    "decision persisted"
                );
                Ok(decision)
            }
            Err(wind_storage::StorageError::Constraint(_)) => Err(ApprovalError::Conflict(
                "another decision was recorded first".to_string(),
            )),
            Err(error) => Err(ApprovalError::Storage(error)),
        }
    }

    /// Expire every pending request whose deadline passed. Returns the ids.
    pub fn expire_due(&self) -> Result<Vec<String>, ApprovalError> {
        let now = self.clock.now();
        let expired = self
            .storage
            .commit(move |tx| ApprovalRequestRepository.expire_due(tx, now))?;
        Ok(expired)
    }

    /// Validate an approval against the exact operation and consume it inside
    /// the caller's transaction. Must be called in the same transaction that
    /// persists the dispatch marker.
    pub fn vet_in_tx(
        &self,
        tx: &WriteTx<'_>,
        operation: &ToolOperation,
        now: Timestamp,
    ) -> Result<String, ApprovalError> {
        let request = ApprovalRequestRepository
            .latest_for_operation(&tx.as_read(), &operation.operation_id)?
            .ok_or_else(|| ApprovalError::NotFound(operation.operation_id.to_string()))?;
        if request.state == ApprovalState::Expired {
            return Err(ApprovalError::Expired {
                expired_at: request.expires_at.to_rfc3339_utc(),
            });
        }
        if request.state != ApprovalState::Approved {
            return Err(ApprovalError::WrongState {
                expected: ApprovalState::Approved.as_str().to_string(),
                actual: request.state.as_str().to_string(),
            });
        }
        if request.expires_at <= now {
            // Expiry is enforced here; the durable transition is applied by
            // `expire_due` so this validation stays inside the caller's
            // (possibly rolled-back) transaction without lying about state.
            return Err(ApprovalError::Expired {
                expired_at: request.expires_at.to_rfc3339_utc(),
            });
        }
        if request.tool_id != operation.tool_id
            || request.tool_version != operation.tool_version
            || request.arguments_hash != operation.arguments_hash
            || request.principal_id != operation.principal_id
            || request.workspace_id != operation.workspace_id
        {
            return Err(ApprovalError::Mismatch(
                "operation identity or arguments changed after approval".to_string(),
            ));
        }
        let decision = ApprovalDecisionRepository
            .get_by_approval(&tx.as_read(), &request.approval_id)?
            .ok_or_else(|| ApprovalError::NotFound(request.approval_id.clone()))?;
        if !decision.approved {
            return Err(ApprovalError::Denied);
        }
        let consumed = ApprovalDecisionRepository.consume(tx, &request.approval_id, now)?;
        if !consumed {
            return Err(ApprovalError::AlreadyConsumed);
        }
        Ok(request.approval_id)
    }

    pub fn pending(&self) -> Result<Vec<ApprovalRequestRow>, ApprovalError> {
        Ok(self
            .storage
            .read(|conn| ApprovalRequestRepository.list_pending(conn))?)
    }

    pub fn get(&self, approval_id: &str) -> Result<Option<ApprovalRequestRow>, ApprovalError> {
        let id = approval_id.to_string();
        Ok(self
            .storage
            .read(move |conn| ApprovalRequestRepository.get(conn, &id))?)
    }

    pub fn latest_for_operation(
        &self,
        operation_id: &OperationId,
    ) -> Result<Option<ApprovalRequestRow>, ApprovalError> {
        let id = operation_id.clone();
        Ok(self
            .storage
            .read(move |conn| ApprovalRequestRepository.latest_for_operation(conn, &id))?)
    }

    /// Convert a persisted request into the public contract.
    pub fn to_contract(row: &ApprovalRequestRow) -> ApprovalRequest {
        ApprovalRequest {
            approval_id: row.approval_id.clone(),
            operation_id: row.operation_id.clone(),
            tool_id: row.tool_id.clone(),
            tool_version: row.tool_version,
            arguments_hash: row.arguments_hash.clone(),
            principal_id: row.principal_id.clone(),
            workspace_id: row.workspace_id.clone(),
            scope: row.scope.clone(),
            state: row.state,
            created_at: row.created_at,
            expires_at: row.expires_at,
        }
    }

    pub fn decision_to_contract(row: &ApprovalDecisionRow) -> ApprovalDecision {
        ApprovalDecision {
            decision_id: row.decision_id.clone(),
            approval_id: row.approval_id.clone(),
            approved: row.approved,
            principal_id: row.principal_id.clone(),
            reason: row.reason.clone(),
            decided_at: row.decided_at,
        }
    }

    fn next_approval_id(&self) -> Result<String, ApprovalError> {
        let raw = self.ids.next_id(IdKind::Operation);
        Ok(format!(
            "apr_{}",
            raw.trim_start_matches(wind_domain::OperationId::PREFIX)
        ))
    }

    fn next_decision_id(&self) -> Result<String, ApprovalError> {
        let raw = self.ids.next_id(IdKind::Operation);
        Ok(format!(
            "dec_{}",
            raw.trim_start_matches(wind_domain::OperationId::PREFIX)
        ))
    }
}
