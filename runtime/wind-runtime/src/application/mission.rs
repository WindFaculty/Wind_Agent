use crate::bootstrap::error::AppError;
use crate::control::execution::{spawn_execution_worker, ExecutionCancels};
use crate::facade::AcceptedCodingExecution;
use crate::WindRuntime;
use std::io;
use std::path::Path;
use std::sync::Arc;
use wind_kernel::{ErrorCode, SessionId};
use wind_protocol::{CommandReceipt, ReceiptDisposition};

pub(crate) struct MissionService {
    runtime: Arc<WindRuntime>,
    cancels: Arc<ExecutionCancels>,
}

#[derive(Debug)]
pub(crate) enum MissionSubmitError {
    Rejected(AppError),
    AcceptedButUnscheduled {
        accepted: AcceptedCodingExecution,
        error: io::Error,
    },
}

impl MissionService {
    pub(crate) fn new(runtime: Arc<WindRuntime>, cancels: Arc<ExecutionCancels>) -> Self {
        Self { runtime, cancels }
    }

    pub(crate) fn submit_new(
        &self,
        workspace_root: &Path,
        goal: &str,
        verify: Option<(String, Vec<String>)>,
        idempotency_key: &str,
    ) -> Result<AcceptedCodingExecution, MissionSubmitError> {
        self.submit_new_with_spawn(
            workspace_root,
            goal,
            verify,
            idempotency_key,
            spawn_execution_worker,
        )
    }

    pub(crate) fn submit_existing(
        &self,
        session_id: &SessionId,
        goal: &str,
        workspace_root: &Path,
        verify: Option<(String, Vec<String>)>,
        idempotency_key: &str,
    ) -> Result<AcceptedCodingExecution, MissionSubmitError> {
        self.ensure_started(session_id)
            .map_err(MissionSubmitError::Rejected)?;
        self.accept_and_schedule(
            session_id,
            goal,
            workspace_root,
            verify,
            idempotency_key,
            spawn_execution_worker,
        )
    }

    fn submit_new_with_spawn<F>(
        &self,
        workspace_root: &Path,
        goal: &str,
        verify: Option<(String, Vec<String>)>,
        idempotency_key: &str,
        spawn: F,
    ) -> Result<AcceptedCodingExecution, MissionSubmitError>
    where
        F: FnOnce(Arc<WindRuntime>, Arc<ExecutionCancels>, String) -> io::Result<()>,
    {
        let receipt = self
            .runtime
            .sessions
            .create_for_workspace(workspace_root, "new", Some(idempotency_key))
            .map_err(MissionSubmitError::Rejected)?;
        let session_id = session_id_from_receipt(&receipt).map_err(MissionSubmitError::Rejected)?;
        let created_new = receipt.disposition == ReceiptDisposition::Accepted;
        let result = self.start_and_accept(&session_id, goal, verify, idempotency_key, spawn);
        match result {
            Err(MissionSubmitError::Rejected(error)) if created_new => {
                self.rollback_new_session(&session_id);
                Err(MissionSubmitError::Rejected(error))
            }
            other => other,
        }
    }

    fn start_and_accept<F>(
        &self,
        session_id: &SessionId,
        goal: &str,
        verify: Option<(String, Vec<String>)>,
        idempotency_key: &str,
        spawn: F,
    ) -> Result<AcceptedCodingExecution, MissionSubmitError>
    where
        F: FnOnce(Arc<WindRuntime>, Arc<ExecutionCancels>, String) -> io::Result<()>,
    {
        let workspace_root = self
            .runtime
            .sessions
            .workspace_root(session_id)
            .map_err(MissionSubmitError::Rejected)?;
        self.ensure_started(session_id)
            .map_err(MissionSubmitError::Rejected)?;
        self.accept_and_schedule(
            session_id,
            goal,
            &workspace_root,
            verify,
            idempotency_key,
            spawn,
        )
    }

    fn accept_and_schedule<F>(
        &self,
        session_id: &SessionId,
        goal: &str,
        workspace_root: &Path,
        verify: Option<(String, Vec<String>)>,
        idempotency_key: &str,
        spawn: F,
    ) -> Result<AcceptedCodingExecution, MissionSubmitError>
    where
        F: FnOnce(Arc<WindRuntime>, Arc<ExecutionCancels>, String) -> io::Result<()>,
    {
        let accepted = self
            .runtime
            .agents
            .accept_coding_execution(session_id, goal, workspace_root, verify, idempotency_key)
            .map_err(MissionSubmitError::Rejected)?;
        let operation_id = accepted.operation_id.clone();
        match spawn(
            Arc::clone(&self.runtime),
            Arc::clone(&self.cancels),
            operation_id,
        ) {
            Ok(()) => Ok(accepted),
            Err(error) => Err(MissionSubmitError::AcceptedButUnscheduled { accepted, error }),
        }
    }

    fn ensure_started(&self, session_id: &SessionId) -> Result<(), AppError> {
        match self.runtime.sessions.start(session_id, None) {
            Ok(receipt) => match receipt.error {
                None => Ok(()),
                Some(error) if error.code == ErrorCode::InvalidTransition => Ok(()),
                Some(error) => Err(AppError::Rejected(error)),
            },
            Err(error) => Err(error),
        }
    }

    fn rollback_new_session(&self, session_id: &SessionId) {
        let view = match self.runtime.sessions.show(session_id) {
            Ok(view) => view,
            Err(error) => {
                self.runtime.mark_degraded(format!(
                    "mission rollback could not inspect session {session_id}: {error}"
                ));
                return;
            }
        };
        if !view.turns.is_empty() || view.state.as_str() != "ACTIVE" {
            return;
        }
        match self.runtime.sessions.cancel(session_id, None) {
            Ok(receipt) if receipt.error.is_none() => {}
            Ok(receipt) => {
                let reason = receipt
                    .error
                    .map(|error| error.to_string())
                    .unwrap_or_else(|| "unknown session cancellation failure".to_string());
                self.runtime.mark_degraded(format!(
                    "mission rollback could not cancel session {session_id}: {reason}"
                ));
            }
            Err(error) => self.runtime.mark_degraded(format!(
                "mission rollback could not cancel session {session_id}: {error}"
            )),
        }
    }
}

fn session_id_from_receipt(receipt: &CommandReceipt) -> Result<SessionId, AppError> {
    if let Some(error) = &receipt.error {
        return Err(AppError::Rejected(error.clone()));
    }
    let raw = receipt
        .result
        .as_ref()
        .and_then(|value| value.get("session_id"))
        .and_then(|value| value.as_str())
        .ok_or_else(|| {
            AppError::Internal("session.create receipt is missing session_id".to_string())
        })?;
    SessionId::new(raw).map_err(|error| AppError::Internal(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composition::test_support::scripted_runtime;

    #[test]
    fn acceptance_failure_cancels_only_the_new_mission_session() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = scripted_runtime(dir.path());
        let existing_receipt = runtime
            .sessions
            .create_for_workspace(dir.path(), "new", Some("mission-existing-create"))
            .unwrap();
        let existing = session_id_from_receipt(&existing_receipt).unwrap();
        runtime.sessions.start(&existing, None).unwrap();
        let existing_accepted = runtime
            .agents
            .accept_coding_execution(
                &existing,
                "existing goal",
                dir.path(),
                None,
                "mission-collision",
            )
            .unwrap();
        let service =
            MissionService::new(Arc::clone(&runtime), Arc::new(ExecutionCancels::default()));

        let result = service.submit_new(dir.path(), "new goal", None, "mission-collision");
        assert!(matches!(result, Err(MissionSubmitError::Rejected(_))));

        let sessions = runtime.sessions.list(true).unwrap();
        let new_session = sessions
            .iter()
            .find(|session| session.session_id != existing)
            .expect("the failed mission created one session");
        assert_eq!(new_session.state.as_str(), "CANCELLED");
        assert_eq!(
            runtime.sessions.show(&existing).unwrap().state.as_str(),
            "ACTIVE"
        );
        assert_eq!(
            runtime
                .agents
                .coding_execution(&existing_accepted.operation_id)
                .unwrap()
                .unwrap()
                .state,
            "QUEUED"
        );
    }

    #[test]
    fn spawn_failure_keeps_durable_acceptance_and_active_session() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = scripted_runtime(dir.path());
        let service =
            MissionService::new(Arc::clone(&runtime), Arc::new(ExecutionCancels::default()));
        let result = service.submit_new_with_spawn(
            dir.path(),
            "goal",
            None,
            "mission-spawn-failure",
            |_, _, _| Err(io::Error::other("injected spawn failure")),
        );
        let accepted = match result {
            Err(MissionSubmitError::AcceptedButUnscheduled { accepted, .. }) => accepted,
            other => panic!("expected an unscheduled durable acceptance, got {other:?}"),
        };
        let execution = runtime
            .agents
            .coding_execution(&accepted.operation_id)
            .unwrap()
            .unwrap();
        assert_eq!(execution.state, "QUEUED");
        assert_eq!(
            runtime
                .sessions
                .show(&accepted.session_id)
                .unwrap()
                .state
                .as_str(),
            "ACTIVE"
        );
    }
}
