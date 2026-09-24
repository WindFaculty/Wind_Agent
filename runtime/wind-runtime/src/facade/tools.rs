//! Tool facade: advertised schemas, approvals and the durable tool ledger
//! summary used by `wind session show`.

use crate::bootstrap::error::AppError;
use crate::composition::core_modules::RuntimeCore;
use std::collections::BTreeSet;
use std::sync::Arc;
use wind_adapters::persistence::{ToolOperationRepository, VerificationRunRepository};
use wind_kernel::SessionId;
use wind_model::domain::ToolSchema;
use wind_security::{ApprovalDecisionRow, ApprovalRequestRow};
use wind_tooling::ToolOperationState;

/// Runtime facade for tool execution state (read/approval only; execution
/// itself happens inside the agent coding loop).
pub struct ToolFacade {
    core: Arc<RuntimeCore>,
}

impl ToolFacade {
    pub(crate) fn new(core: Arc<RuntimeCore>) -> Self {
        Self { core }
    }

    /// Tool schemas advertised to the model in this runtime profile.
    pub fn schemas(&self) -> Vec<ToolSchema> {
        self.core.tooling.tool_schemas()
    }

    /// P03: the capability + policy + execution broker shared by the runtime.
    pub fn broker(&self) -> Arc<wind_security::CapabilityBroker> {
        self.core.tooling.broker()
    }

    /// P31: files currently in the code-intelligence index (`0` when the
    /// workspace has no intelligence index). Used by startup diagnostics.
    pub fn indexed_files(&self) -> usize {
        self.core.tooling.indexed_files()
    }

    /// P6 banner: the resolved default decisions for read-only, mutation and
    /// external side effects (config-derived, never hardcoded).
    pub fn policy_summary(&self) -> String {
        let policy = &self.core.tooling.config.policy;
        format!(
            "read-only={} mutation={} external={}",
            policy.default_read_only.as_str(),
            policy.default_mutation.as_str(),
            policy.default_external.as_str()
        )
    }

    /// Pending approval requests.
    pub fn pending_approvals(&self) -> Result<Vec<ApprovalRequestRow>, AppError> {
        self.core.tooling.pending_approvals()
    }

    /// Record an approval decision.
    pub fn decide_approval(
        &self,
        approval_id: &str,
        approved: bool,
        reason: Option<&str>,
    ) -> Result<ApprovalDecisionRow, AppError> {
        self.core
            .tooling
            .decide_approval(approval_id, &self.core.principal_id, approved, reason)
    }

    /// Durable tool-ledger and verification summary used by the recovery
    /// presentation (`wind session show`). Unknown operations are reported
    /// honestly; they are never presented as completed.
    pub fn session_tool_summary(
        &self,
        session_id: &SessionId,
    ) -> Result<ToolLedgerSummary, AppError> {
        let session = session_id.clone();
        let operations = self
            .core
            .storage
            .read(move |conn| ToolOperationRepository.list_by_session(conn, &session))?;
        let mut summary = ToolLedgerSummary::default();
        for operation in &operations {
            match operation.state {
                ToolOperationState::Succeeded => summary.completed_operations += 1,
                ToolOperationState::Failed => summary.failed_operations += 1,
                ToolOperationState::Denied => summary.denied_operations += 1,
                ToolOperationState::OutcomeUnknown => summary.unknown_operations += 1,
                ToolOperationState::WaitingApproval => summary.waiting_approval += 1,
                _ => {}
            }
        }
        let operation_ids: BTreeSet<&str> = operations
            .iter()
            .map(|operation| operation.operation_id.as_str())
            .collect();
        summary.pending_approvals = self
            .core
            .tooling
            .pending_approvals()?
            .iter()
            .filter(|request| operation_ids.contains(request.operation_id.as_str()))
            .count() as u64;
        let session = session_id.clone();
        summary.latest_verification_state = self
            .core
            .storage
            .read(move |conn| VerificationRunRepository.latest_for_session(conn, &session))?
            .map(|row| row.state.as_str().to_string());
        Ok(summary)
    }
}

/// Durable tool-ledger summary for recovery presentation.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ToolLedgerSummary {
    pub completed_operations: u64,
    pub failed_operations: u64,
    pub denied_operations: u64,
    pub unknown_operations: u64,
    pub waiting_approval: u64,
    pub pending_approvals: u64,
    pub latest_verification_state: Option<String>,
}
