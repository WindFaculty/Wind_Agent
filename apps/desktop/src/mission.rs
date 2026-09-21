//! Missions: validated goal + constraints + acceptance criteria (WA03.P4.T1).
//!
//! A mission never derives a budget from an old account/profile: budget is an
//! explicit Settings value. The draft validates the required fields before any
//! host call, so the UI fails locally instead of creating a half-formed task.

use crate::deliverable::DeliverableView;
use crate::plane::ControlPlaneClient;
use std::time::{Duration, Instant};
use wind_runtime::control::{ControlClientError, TaskView};

/// A deterministic verification plan attached to a mission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationPlan {
    pub command: String,
    pub args: Vec<String>,
}

impl VerificationPlan {
    pub fn new(command: impl Into<String>, args: &[&str]) -> Self {
        Self {
            command: command.into(),
            args: args.iter().map(|arg| arg.to_string()).collect(),
        }
    }

    fn as_pair(&self) -> (&str, Vec<&str>) {
        (
            self.command.as_str(),
            self.args.iter().map(String::as_str).collect(),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MissionDraft {
    pub goal: String,
    pub constraints: Vec<String>,
    pub acceptance_criteria: Vec<String>,
    /// Workspace override; `None` uses the host's workspace.
    pub workspace_root: Option<String>,
    /// Optional deterministic verification command.
    pub verification: Option<VerificationPlan>,
}

impl MissionDraft {
    pub fn new(goal: impl Into<String>) -> Self {
        Self {
            goal: goal.into(),
            ..Self::default()
        }
    }

    pub fn with_constraint(mut self, constraint: impl Into<String>) -> Self {
        self.constraints.push(constraint.into());
        self
    }

    pub fn with_acceptance_criterion(mut self, criterion: impl Into<String>) -> Self {
        self.acceptance_criteria.push(criterion.into());
        self
    }

    pub fn with_workspace_root(mut self, root: impl Into<String>) -> Self {
        self.workspace_root = Some(root.into());
        self
    }

    pub fn with_verification(mut self, command: impl Into<String>, args: &[&str]) -> Self {
        self.verification = Some(VerificationPlan::new(command, args));
        self
    }

    /// Required-field validation. Empty goal/constraint/criterion is rejected;
    /// whitespace-only input is blank.
    pub fn validate(&self) -> Result<(), MissionError> {
        if self.goal.trim().is_empty() {
            return Err(MissionError::MissingGoal);
        }
        for (index, constraint) in self.constraints.iter().enumerate() {
            if constraint.trim().is_empty() {
                return Err(MissionError::BlankConstraint(index));
            }
        }
        for (index, criterion) in self.acceptance_criteria.iter().enumerate() {
            if criterion.trim().is_empty() {
                return Err(MissionError::BlankCriterion(index));
            }
        }
        if let Some(verification) = &self.verification {
            if verification.command.trim().is_empty() {
                return Err(MissionError::BlankVerificationCommand);
            }
        }
        Ok(())
    }

    /// Create the durable task for this mission. The caller supplies the
    /// idempotency key so a retried submit never creates two tasks.
    pub fn create<C: ControlPlaneClient>(
        &self,
        client: &mut C,
        idempotency_key: &str,
    ) -> Result<TaskView, MissionCreateError> {
        self.validate()?;
        client
            .create_task(
                "new",
                self.workspace_root.as_deref(),
                Some(self.goal.trim()),
                idempotency_key,
            )
            .map_err(MissionCreateError::Client)
    }

    /// Submit the mission as a typed goal and project the host's deliverable in
    /// one round trip. The response carries both the durable task and, when the
    /// host ran a coding turn, the patch/verification projection.
    pub fn submit<C: ControlPlaneClient>(
        &self,
        client: &mut C,
        idempotency_key: &str,
    ) -> Result<MissionSubmission, MissionCreateError> {
        self.validate()?;
        let verification = self.verification.as_ref().map(VerificationPlan::as_pair);
        let value = client
            .create_task_raw(
                "new",
                self.workspace_root.as_deref(),
                Some(self.goal.trim()),
                verification
                    .as_ref()
                    .map(|(command, args)| (*command, args.as_slice())),
                idempotency_key,
            )
            .map_err(MissionCreateError::Client)?;
        let task: TaskView = serde_json::from_value(value.clone())
            .map_err(|error| MissionCreateError::Projection(error.to_string()))?;
        let deliverable = value
            .get("execution")
            .and_then(|execution| execution.get("operation_id"))
            .and_then(|value| value.as_str())
            .map(|operation_id| wait_for_delivery(client, operation_id))
            .transpose()?;
        Ok(MissionSubmission { task, deliverable })
    }

    /// Execute the mission's typed goal against an existing task and project
    /// the resulting deliverable.
    pub fn execute<C: ControlPlaneClient>(
        &self,
        client: &mut C,
        task_id: &str,
        idempotency_key: &str,
    ) -> Result<DeliverableView, MissionExecuteError> {
        self.validate()?;
        let verification = self.verification.as_ref().map(VerificationPlan::as_pair);
        let value = client
            .execute_task(
                task_id,
                self.goal.trim(),
                verification
                    .as_ref()
                    .map(|(command, args)| (*command, args.as_slice())),
                idempotency_key,
            )
            .map_err(MissionExecuteError::Client)?;
        let operation_id = value
            .get("operation_id")
            .and_then(|value| value.as_str())
            .ok_or_else(|| {
                MissionExecuteError::Projection(
                    "accepted execution is missing operation_id".to_string(),
                )
            })?;
        wait_for_delivery(client, operation_id).map_err(|error| match error {
            MissionCreateError::Client(error) => MissionExecuteError::Client(error),
            other => MissionExecuteError::Projection(other.to_string()),
        })
    }
}

/// A submitted mission: the durable task plus the projected deliverable.
#[derive(Debug, Clone, PartialEq)]
pub struct MissionSubmission {
    pub task: TaskView,
    pub deliverable: Option<DeliverableView>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MissionError {
    #[error("a mission requires a non-blank goal")]
    MissingGoal,
    #[error("constraint #{0} is blank")]
    BlankConstraint(usize),
    #[error("acceptance criterion #{0} is blank")]
    BlankCriterion(usize),
    #[error("a verification plan requires a non-blank command")]
    BlankVerificationCommand,
}

#[derive(Debug, thiserror::Error)]
pub enum MissionCreateError {
    #[error(transparent)]
    Validation(#[from] MissionError),
    #[error(transparent)]
    Client(#[from] ControlClientError),
    #[error("host returned a malformed task view: {0}")]
    Projection(String),
}

#[derive(Debug, thiserror::Error)]
pub enum MissionExecuteError {
    #[error(transparent)]
    Validation(#[from] MissionError),
    #[error(transparent)]
    Client(#[from] ControlClientError),
    #[error("host returned a malformed execution: {0}")]
    Projection(String),
}

fn wait_for_delivery<C: ControlPlaneClient>(
    client: &mut C,
    operation_id: &str,
) -> Result<DeliverableView, MissionCreateError> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let execution = client
            .get_execution(operation_id)
            .map_err(MissionCreateError::Client)?;
        if matches!(
            execution.state.as_str(),
            "COMPLETED" | "FAILED" | "CANCELLED" | "NEEDS_RECONCILIATION"
        ) {
            let result = execution.result.ok_or_else(|| {
                MissionCreateError::Projection(
                    execution
                        .failure
                        .unwrap_or_else(|| "terminal execution has no delivery".to_string()),
                )
            })?;
            return Ok(DeliverableView::from_delivery(&result));
        }
        if Instant::now() >= deadline {
            return Err(MissionCreateError::Projection(
                "timed out waiting for accepted execution".to_string(),
            ));
        }
        std::thread::yield_now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakePlane;

    #[test]
    fn required_fields_are_validated_before_any_host_call() {
        assert_eq!(
            MissionDraft::new("  ").validate(),
            Err(MissionError::MissingGoal)
        );
        assert_eq!(
            MissionDraft::new("do it").with_constraint("  ").validate(),
            Err(MissionError::BlankConstraint(0))
        );
        assert_eq!(
            MissionDraft::new("do it")
                .with_acceptance_criterion("")
                .validate(),
            Err(MissionError::BlankCriterion(0))
        );
        assert!(MissionDraft::new("do it")
            .with_constraint("no network")
            .with_acceptance_criterion("tests pass")
            .validate()
            .is_ok());
    }

    #[test]
    fn a_valid_mission_creates_one_task() {
        let mut plane = FakePlane::default();
        let mission = MissionDraft::new("ship the feature").with_acceptance_criterion("tests pass");
        let task = mission.create(&mut plane, "M-1").unwrap();
        assert_eq!(task.state, "CREATED");
        assert_eq!(plane.created_goals, vec!["ship the feature".to_string()]);
    }

    #[test]
    fn a_blank_verification_command_is_rejected() {
        let mission = MissionDraft::new("do it").with_verification("  ", &["/C", "x"]);
        assert_eq!(
            mission.validate(),
            Err(MissionError::BlankVerificationCommand)
        );
    }

    #[test]
    fn submit_projects_the_host_deliverable() {
        let mut plane = FakePlane::default();
        let mission = MissionDraft::new("fix the bug")
            .with_verification("cmd", &["/C", "check.cmd"])
            .with_acceptance_criterion("check exits 0");
        let submission = mission.submit(&mut plane, "M-SUBMIT").unwrap();
        assert_eq!(submission.task.session_state, "ACTIVE");
        let deliverable = submission.deliverable.unwrap();
        assert!(deliverable.is_completed());
        assert!(deliverable.verification.is_some());
    }

    #[test]
    fn execute_runs_the_typed_goal() {
        let mut plane = FakePlane::default();
        let mission = MissionDraft::new("fix the bug");
        let deliverable = mission.execute(&mut plane, "ses_fake_1", "M-EXEC").unwrap();
        assert!(deliverable.available);
        assert_eq!(plane.executed_goals, vec!["fix the bug".to_string()]);
    }
}
