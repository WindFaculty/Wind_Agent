//! The safety judge for company workers: its request, and the audit record of
//! every action it approves (DES-ORCH-020).

use serde_json::{Value, json};
use windagent_agent::Session;
use windagent_company_api::AutonomyLevel;
use windagent_gateway::safety::{JudgeAction, JudgeRequest, SafetyVerdict};
use windagent_policy::company::{autonomy_label, category_label};
use windagent_policy::{Action, Decision};
use windagent_policy_api::PermissionCategory;
use windagent_store::{AuditKind, AuditRecord};

use super::describe;
use crate::base::Base;

/// Builds the G7 judge action and request for a worker approval (same shape
/// as the coordinator-approval judge in PH11).
pub(crate) fn prepare_judge(
    session: &Session,
    action: &Action,
    decision: &Decision,
    args: &Value,
    tool: &str,
) -> (JudgeAction, Option<JudgeRequest>) {
    let resolved_cwd = args["cwd"]
        .as_str()
        .filter(|path| !path.is_empty() && *path != ".")
        .map(
            |path| match windagent_workspace::paths::resolve(session.workspace(), path, None) {
                Ok(resolved) => resolved.absolute.to_string_lossy().into_owned(),
                Err(windagent_workspace::paths::PathError::OutsideWorkspace { path }) => path,
                Err(_) => path.into(),
            },
        );
    let judge_action = describe(action, decision, args, tool, resolved_cwd.as_deref());
    let note = ["reason", "explanation", "justification"]
        .iter()
        .find_map(|field| args[*field].as_str())
        .map(str::to_owned);
    let request = session
        .safety_request(judge_action.clone(), note)
        .ok()
        .map(|(_, request)| request);
    (judge_action, request)
}

/// Audit fields shared by the core orchestration guard and the legacy
/// background guard for one automatically approved worker action.
pub(crate) struct AutoAllowAudit<'a> {
    pub run_id: &'a str,
    pub task_id: Option<&'a str>,
    pub dispatch_id: Option<&'a str>,
    pub schedule_id: Option<&'a str>,
    pub session_id: &'a str,
    pub tool: &'a str,
    pub action_key: &'a str,
    pub category: PermissionCategory,
    pub action_summary: &'a str,
    pub details: &'a str,
}

pub(crate) fn judge_audit_value(verdict: &SafetyVerdict) -> Value {
    use windagent_gateway::safety::VerdictKind;
    json!({
        "verdict": match verdict.kind {
            VerdictKind::Allow => "allow",
            VerdictKind::Block => "block",
        },
        "category": verdict.category,
        "reason": verdict.reason,
        "backend": verdict.backend,
        "model": verdict.model,
        "prompt_version": verdict.prompt_version,
        "latency_ms": verdict.latency_ms,
        "fail_closed": verdict.fail_closed,
        "p_block": verdict.p_block,
    })
}

/// Writes and flushes the `AuditKind::Permission` record for an automatic
/// approval. Returns `false` when the audit could not be persisted (the
/// caller must fall back to a human decision).
pub(crate) async fn audit_company_auto_allow(
    state: &Base,
    base: &AutoAllowAudit<'_>,
    autonomy: AutonomyLevel,
    verdict: &SafetyVerdict,
) -> bool {
    let label = autonomy_label(autonomy);
    let mut data = json!({
        "run_id": base.run_id,
        "session_id": base.session_id,
        "tool": base.tool,
        "action_key": base.action_key,
        "category": category_label(base.category),
        "action": base.action_summary,
        "details": base.details,
        "scope": "coordinator",
        "autonomy": label,
        "approver": format!("policy:{label}"),
        "decision": "allow",
        "reason": "employee autonomy auto-approved after G7 safety judge",
        "judge": judge_audit_value(verdict),
    });
    if let Some(task_id) = base.task_id {
        data["task_id"] = json!(task_id);
    }
    if let Some(dispatch_id) = base.dispatch_id {
        data["dispatch_id"] = json!(dispatch_id);
    }
    if let Some(schedule_id) = base.schedule_id {
        data["schedule_id"] = json!(schedule_id);
    }
    state
        .audit
        .append(AuditRecord::new(AuditKind::Permission, data))
        .is_ok()
        && state.audit.flush().await.is_ok()
}
