//! Missions: validated goal + constraints + acceptance criteria (WA03.P4.T1).
//!
//! A mission never derives a budget from an old account/profile: budget is an
//! explicit Settings value. The draft validates the required fields before any
//! host call, so the UI fails locally instead of creating a half-formed task.

use crate::plane::ControlPlaneClient;
use wind_runtime::control::{ControlClientError, TaskView};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MissionDraft {
    pub goal: String,
    pub constraints: Vec<String>,
    pub acceptance_criteria: Vec<String>,
    /// Workspace override; `None` uses the host's workspace.
    pub workspace_root: Option<String>,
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
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MissionError {
    #[error("a mission requires a non-blank goal")]
    MissingGoal,
    #[error("constraint #{0} is blank")]
    BlankConstraint(usize),
    #[error("acceptance criterion #{0} is blank")]
    BlankCriterion(usize),
}

#[derive(Debug, thiserror::Error)]
pub enum MissionCreateError {
    #[error(transparent)]
    Validation(#[from] MissionError),
    #[error(transparent)]
    Client(#[from] ControlClientError),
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
}
