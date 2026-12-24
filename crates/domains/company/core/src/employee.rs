//! What an employee works with: the model of a task and the MCP servers.

use windagent_company_api::{EmployeeHarness, ModelPolicy, TaskKind};
use windagent_extension_api::McpServerConfig;
use windagent_types::ModelRef;

/// Per-employee model tier by task kind (Phase 4), deterministic
/// first-entry pick (the gateway auto classifier is not consulted —
/// it needs eligibility pools the profile does not carry):
/// a non-auto schedule-pinned model wins, then Review→strong,
/// Synthesis→light, Work→standard first entry, then the policy
/// default model, else `None` (existing auto resolution).
pub fn pick_model(
    policy: &ModelPolicy,
    kind: TaskKind,
    schedule_model: Option<&ModelRef>,
) -> Option<ModelRef> {
    if let Some(model) = schedule_model.filter(|model| !model.is_auto()) {
        return Some(model.clone());
    }
    let tier = match kind {
        TaskKind::Review => &policy.strong,
        TaskKind::Synthesis => &policy.light,
        TaskKind::Work => &policy.standard,
    };
    if let Some(model) = tier.iter().find(|model| !model.is_auto()) {
        return Some(model.clone());
    }
    policy
        .default_model
        .clone()
        .filter(|model| !model.is_auto())
}

/// The MCP servers a company run may see: the employee profile allowlist
/// intersected with globally enabled MCP servers (Phase 2; shared by the
/// background executor and eval runner).
#[must_use]
pub fn effective_mcp_servers(
    employee_servers: &[String],
    configured: Option<&[McpServerConfig]>,
) -> Vec<String> {
    let globally_enabled: Vec<&str> = configured
        .unwrap_or_default()
        .iter()
        .filter(|server| server.enabled)
        .map(|server| server.id.as_str())
        .collect();
    employee_servers
        .iter()
        .filter(|id| globally_enabled.contains(&id.as_str()))
        .cloned()
        .collect()
}

/// The orchestration worker that plays this employee.
#[must_use]
pub fn agent_name(harness: &EmployeeHarness) -> String {
    let EmployeeHarness::Acp { agent_id } = harness else {
        return "internal".to_string();
    };
    match agent_id.trim() {
        id @ ("codex" | "claude_code") => id.to_string(),
        id if id.starts_with("acp:") => id.to_string(),
        id => format!("acp:{id}"),
    }
}
