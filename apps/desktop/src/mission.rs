//! Missions: validated goal + constraints + acceptance criteria (WA03.P4.T1, P01).
//!
//! A mission never derives a budget from an old account/profile: budget is an
//! explicit Settings value. The draft validates the required fields before any
//! host call, so the UI fails locally instead of creating a half-formed task.
//!
//! P01 splits the contract in three:
//!
//! * `create` is lifecycle only and records a `CREATED` task;
//! * `execute` runs a goal against an existing task;
//! * `submit` creates the task and accepts its execution atomically, returning
//!   the durable [`MissionAccepted`] identity. The desktop product path uses
//!   `submit` only, and a bare goal always reaches the coding loop.

use crate::plane::ControlPlaneClient;
use serde_json::Value;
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

    /// Create the durable task for this mission. Lifecycle only: the task is
    /// recorded in `CREATED` and no execution is accepted. The caller supplies
    /// the idempotency key so a retried create never creates two tasks.
    pub fn create<C: ControlPlaneClient>(
        &self,
        client: &mut C,
        idempotency_key: &str,
    ) -> Result<TaskView, MissionCreateError> {
        self.validate()?;
        client
            .create_task("new", self.workspace_root.as_deref(), idempotency_key)
            .map_err(MissionCreateError::Client)
    }

    /// Submit the mission: create the task and durably accept its coding
    /// execution as one operation. A rejection is explicit; the caller never
    /// receives a task that is presented as running without an operation.
    pub fn submit<C: ControlPlaneClient>(
        &self,
        client: &mut C,
        idempotency_key: &str,
    ) -> Result<MissionAccepted, MissionCreateError> {
        self.validate()?;
        let verification = self.verification.as_ref().map(VerificationPlan::as_pair);
        let value = client
            .mission_submit(
                self.workspace_root.as_deref(),
                self.goal.trim(),
                verification
                    .as_ref()
                    .map(|(command, args)| (*command, args.as_slice())),
                idempotency_key,
            )
            .map_err(MissionCreateError::Client)?;
        MissionAccepted::from_value(&value).map_err(MissionCreateError::Projection)
    }
}

/// The durable identity of an accepted mission. The operation may still be
/// `QUEUED`: acceptance means the host persisted the task, turn and queue row,
/// not that a worker has claimed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissionAccepted {
    pub session_id: String,
    /// Protocol-v1 compatibility alias for `session_id`.
    pub task_id: String,
    pub operation_id: String,
    pub state: String,
}

impl MissionAccepted {
    /// Project the host's acceptance view. Missing identity is a projection
    /// failure, never a fabricated operation.
    fn from_value(value: &Value) -> Result<Self, String> {
        let field = |name: &str| value.get(name).and_then(Value::as_str).map(str::to_string);
        let session_id = field("session_id")
            .ok_or_else(|| "accepted mission is missing session_id".to_string())?;
        let operation_id = field("operation_id")
            .ok_or_else(|| "accepted mission is missing operation_id".to_string())?;
        let state =
            field("state").ok_or_else(|| "accepted mission is missing state".to_string())?;
        Ok(Self {
            task_id: field("task_id").unwrap_or_else(|| session_id.clone()),
            session_id,
            operation_id,
            state,
        })
    }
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
    #[error("host returned a malformed mission acceptance: {0}")]
    Projection(String),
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
    fn create_and_execute_are_separate_operations() {
        let mut plane = FakePlane::default();
        let mission = MissionDraft::new("ship the feature").with_acceptance_criterion("tests pass");
        let task = mission.create(&mut plane, "M-1").unwrap();
        assert_eq!(task.state, "CREATED");
        assert!(
            plane.submitted_goals.is_empty(),
            "a lifecycle create must not accept an execution"
        );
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
    fn submit_creates_and_executes_the_mission() {
        let mut plane = FakePlane::default();
        let mission = MissionDraft::new("fix the bug")
            .with_verification("cmd", &["/C", "check.cmd"])
            .with_acceptance_criterion("check exits 0");
        let accepted = mission.submit(&mut plane, "M-SUBMIT").unwrap();
        assert_eq!(accepted.session_id, "ses_fake_1");
        assert_eq!(accepted.task_id, "ses_fake_1");
        assert_eq!(accepted.operation_id, "cex_fake_1");
        assert_eq!(accepted.state, "QUEUED");
        assert_eq!(plane.submitted_goals, vec!["fix the bug".to_string()]);
    }

    #[test]
    fn a_malformed_acceptance_is_never_projected_as_a_running_mission() {
        let value = serde_json::json!({"session_id": "ses_1", "state": "QUEUED"});
        assert!(MissionAccepted::from_value(&value).is_err());
    }
}
