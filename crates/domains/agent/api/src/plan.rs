//! Plans and specs a session has written down.

use windagent_session_api::SpecTask;

/// One proposed plan persisted in a session's event log (`PlanProposed`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposedPlanRecord {
    pub plan_id: String,
    pub path: String,
    pub title: Option<String>,
    pub text: String,
}

/// Full spec state read from disk for `spec/get` and `plan/execute`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecRecord {
    pub spec_id: String,
    pub requirements_path: String,
    pub design_path: String,
    pub tasks_path: String,
    pub tasks: Vec<SpecTask>,
    pub requirements: Option<String>,
    pub design: Option<String>,
    pub tasks_markdown: Option<String>,
}
