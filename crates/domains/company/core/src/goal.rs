//! What a new goal needs before the company starts on it.

use windagent_company_api::CompanySettings;
use windagent_gateway_api::{Budget, BudgetScope};

/// `company/start` gate (Phase 2): the company tier must be enabled in
/// settings (absent settings count as disabled), the goal must be
/// non-empty, and a Background budget is required when the settings
/// say so (`require_background_budget`, default true when present).
pub fn validate_start(
    goal_title: &str,
    goal_statement: &str,
    budgets: &[Budget],
    company: Option<&CompanySettings>,
) -> Result<(), String> {
    let Some(company) = company.filter(|company| company.enabled) else {
        return Err("company disabled".to_string());
    };
    if goal_title.trim().is_empty() {
        return Err("goal_title must not be empty".to_string());
    }
    if goal_statement.trim().is_empty() {
        return Err("goal_statement must not be empty".to_string());
    }
    if company.require_background_budget
        && !budgets
            .iter()
            .any(|budget| budget.scope == BudgetScope::Background)
    {
        return Err("a Background-scope budget is required before starting a company".to_string());
    }
    Ok(())
}
