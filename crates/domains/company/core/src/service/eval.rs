use windagent_company_api::{EvalRun, EvalSuite, TaskKind};
use windagent_types::{EmployeeId, ErrorCode, Failure, ModelRef, RunState};

use super::Company;
use crate::error::{internal, invalid};
use crate::{employee, suite};

impl Company {
    pub fn upsert_suite(&self, input: &EvalSuite) -> Result<EvalSuite, Failure> {
        let input = suite::normalized(input);
        suite::validate(&input).map_err(invalid)?;
        self.store
            .upsert_eval_suite(&input, self.clock.wall_ms())
            .map_err(internal)?;
        Ok(input)
    }

    pub fn suite(&self, id: &str) -> Result<Option<EvalSuite>, Failure> {
        self.store.get_eval_suite(id).map_err(internal)
    }

    pub fn eval_run(&self, id: &str) -> Result<Option<EvalRun>, Failure> {
        self.store.get_eval_run(id).map_err(internal)
    }

    /// Records a run as started; the host then works through its cases.
    pub fn start_eval(
        &self,
        suite: &EvalSuite,
        employee_id: &EmployeeId,
        skill_version: Option<String>,
    ) -> Result<EvalRun, Failure> {
        if skill_version.as_ref().is_some_and(|v| v.trim().is_empty()) {
            return Err(invalid("skill_version must not be empty"));
        }
        let profile = self
            .employee(employee_id)?
            .ok_or_else(|| Failure::from(ErrorCode::NotFound))?;
        let run = EvalRun {
            id: format!("eval-{}", uuid::Uuid::new_v4()),
            suite_id: suite.id.clone(),
            skill_version,
            employee_id: employee_id.clone(),
            model_ref: employee::pick_model(&profile.model_policy, TaskKind::Work, None)
                .unwrap_or_else(ModelRef::auto),
            state: RunState::Running,
            case_ids: suite.cases.iter().map(|case| case.id.clone()).collect(),
            results: Vec::new(),
            spent_usd: "0".to_string(),
            notes: String::new(),
            created_ms: self.now(),
        };
        self.store.insert_eval_run(&run).map_err(internal)?;
        Ok(run)
    }
}
