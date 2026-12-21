//! Company worker policy shared by the orchestration core guard
//! (`WorkerApprovalGuard`) and the legacy company background guard
//! (`HostBackgroundGuard`, DES-ORCH-020).
//!
//! Employee autonomy Q7: automatic approval always runs the G7 safety judge
//! (fail-closed) and never widens hard policy denials or human-only asks;
//! judge block/error/disabled falls back to a human decision, and every
//! automatic approval is audited as `AuditKind::Permission`.

use std::path::Path;
use std::sync::Arc;

use serde_json::{Value, json};
use windagent_agent::Session;
use windagent_gateway::safety::{JudgeAction, JudgeRequest, SafetyVerdict};
use windagent_policy::{Action, AgentKind, CanonicalPath, Decision, auto_mode_block};
use windagent_protocol::v3::{AutonomyLevel, PendingApproval, PermissionCategory};
use windagent_store::{AuditKind, AuditRecord};

use crate::orchestration::approvals::{ApprovalScope, approval_scope};
use crate::safety::describe;
use crate::scheduler::executor::pending_for_action;
use crate::state::HostState;

/// How employee autonomy resolves one pending approval ask.
pub(crate) enum AutonomyRoute {
    /// Hard policy denial; never approvable.
    HardDeny(String),
    /// Ask a human (no coordinator exists for company runs).
    HumanOnly {
        reason: String,
        /// True when a Coordinator-scope ask was downgraded (ask_always or the
        /// global `coordinator_can_approve` switch is off).
        converted: bool,
    },
    /// Automatic approval through the G7 safety judge (fail-closed).
    Judge,
}

/// One company worker action that needs an approval decision.
pub(crate) struct CompanyPendingAsk {
    pub pending: PendingApproval,
    pub scope: ApprovalScope,
    /// Decision used for the G7 judge request (policy Ask, or an Ask promoted
    /// from an Allow by the company allowlist / auto-mode block rules).
    pub effective_decision: Decision,
}

pub(crate) fn autonomy_label(autonomy: AutonomyLevel) -> &'static str {
    match autonomy {
        AutonomyLevel::AskAlways => "ask_always",
        AutonomyLevel::AutoInsidePolicy => "auto_inside_policy",
        AutonomyLevel::Unsupervised => "unsupervised",
    }
}

pub(crate) fn category_label(category: PermissionCategory) -> String {
    serde_json::to_value(category)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| format!("{category:?}"))
}

/// True when `name` (e.g. `acp:opencode` or `codex`) is declared in an
/// employee `acp_agents` list.
pub(crate) fn agent_declared(list: &[String], name: &str) -> bool {
    let bare = name.strip_prefix("acp:").unwrap_or(name);
    list.iter().any(|entry| {
        entry == name || entry == bare || entry.strip_prefix("acp:").unwrap_or(entry) == bare
    })
}

/// MCP server / ACP agent declared in the employee profile (effective
/// allowlist for MCP, raw list for ACP agents).
fn external_declared(action: &Action, mcp_servers: &[String], acp_agents: &[String]) -> bool {
    match action {
        Action::ExternalToolCall { server, .. } => mcp_servers.iter().any(|entry| entry == server),
        Action::SpawnAgent {
            kind: AgentKind::External(name),
            ..
        } => agent_declared(acp_agents, name),
        _ => false,
    }
}

/// Company allowlist: out-of-profile MCP server / ACP agent on an allowed
/// action becomes an approval ask (human-only for every autonomy level).
fn company_allowlist_ask(
    action: &Action,
    mcp_servers: &[String],
    acp_agents: &[String],
) -> Option<(PermissionCategory, String, Vec<String>)> {
    match action {
        Action::ExternalToolCall { server, tool, .. }
            if !mcp_servers.iter().any(|entry| entry == server) =>
        {
            Some((
                PermissionCategory::ExternalAgent,
                "Máy chủ MCP nằm ngoài danh sách cho phép của nhân viên công ty.".to_string(),
                vec![format!("{server}/{tool}")],
            ))
        }
        Action::SpawnAgent {
            kind: AgentKind::External(name),
            ..
        } if !agent_declared(acp_agents, name) => Some((
            PermissionCategory::ExternalAgent,
            "Agent ngoài chưa được khai báo cho nhân viên công ty này.".to_string(),
            vec![name.clone()],
        )),
        _ => None,
    }
}

fn auto_block_details(action: &Action) -> Vec<String> {
    match action {
        Action::ReadFile { path, .. }
        | Action::WriteFile { path, .. }
        | Action::DeleteFile { path, .. } => vec![path.as_str().to_string()],
        Action::RunCommand { command_line, .. } => vec![command_line.clone()],
        Action::BrowserAction { target, .. } => vec![target.origin.clone()],
        Action::WebFetch { url, .. }
        | Action::BrowserOpen { url, .. }
        | Action::BrowserDownload { url, .. } => vec![url.clone()],
        Action::ExternalToolCall { server, tool, .. } => vec![format!("{server}/{tool}")],
        Action::SpawnAgent {
            kind: AgentKind::External(name),
            ..
        } => vec![name.clone()],
        _ => Vec::new(),
    }
}

fn auto_block_category(rule: windagent_policy::AutoDeny) -> PermissionCategory {
    match rule.category {
        "secret_read" => PermissionCategory::SecretFile,
        "payment_submit" => PermissionCategory::BrowserSubmit,
        _ => PermissionCategory::OutsideWorkspace,
    }
}

pub(crate) fn auto_block_pending(
    action: &Action,
    rule: windagent_policy::AutoDeny,
    root: &CanonicalPath,
    args: &Value,
    tool: &str,
) -> PendingApproval {
    let details = auto_block_details(action);
    pending_for_action(
        auto_block_category(rule),
        rule.reason,
        &details,
        action,
        root,
        args,
        tool,
    )
}

/// Maps one company worker policy decision to its approval ask:
/// - `Err(reason)` for a hard policy denial (no approval row ever);
/// - `Ok(None)` when the action runs without an approval (plain policy Allow);
/// - `Ok(Some(ask))` with the pending approval and its base scope.
///
/// Declared in-profile MCP servers / ACP agents are inside policy
/// (`Coordinator` scope); undeclared ones stay human-only. Auto-mode blocks
/// and every other human-only category stay human-only for every autonomy
/// level.
pub(crate) fn company_pending_ask(
    action: &Action,
    decision: &Decision,
    root: &CanonicalPath,
    args: &Value,
    tool: &str,
    mcp_servers: &[String],
    acp_agents: &[String],
) -> Result<Option<CompanyPendingAsk>, String> {
    if let Decision::Deny { reason } = decision {
        return Err(reason.clone());
    }
    let promoted;
    let effective = match decision {
        Decision::Allow => {
            if let Some((category, reason, details)) =
                company_allowlist_ask(action, mcp_servers, acp_agents)
            {
                promoted = Decision::Ask {
                    category,
                    reason,
                    details,
                };
                &promoted
            } else if let Some(rule) = auto_mode_block(action) {
                let pending = auto_block_pending(action, rule, root, args, tool);
                let scope = ApprovalScope::HumanOnly(format!("auto mode block: {}", rule.category));
                return Ok(Some(CompanyPendingAsk {
                    pending,
                    scope,
                    effective_decision: decision.clone(),
                }));
            } else {
                return Ok(None);
            }
        }
        other => other,
    };
    let Decision::Ask {
        category,
        reason,
        details,
    } = effective
    else {
        return Ok(None);
    };
    let scope = approval_scope(action, effective, Path::new(root.as_str()));
    if let ApprovalScope::HardDeny(reason) = scope {
        return Err(reason);
    }
    let scope = match scope {
        ApprovalScope::HumanOnly(_)
            if matches!(
                effective,
                Decision::Ask {
                    category: PermissionCategory::ExternalAgent,
                    ..
                }
            ) && external_declared(action, mcp_servers, acp_agents) =>
        {
            ApprovalScope::Coordinator
        }
        other => other,
    };
    let pending = pending_for_action(*category, reason, details, action, root, args, tool);
    Ok(Some(CompanyPendingAsk {
        pending,
        scope,
        effective_decision: effective.clone(),
    }))
}

/// Applies employee autonomy to a base approval scope.
///
/// `AutoInsidePolicy` and `Unsupervised` currently behave identically: both
/// auto-approve Coordinator-scope asks through the G7 judge (DES-ORCH-020);
/// there is no extra relaxation for `Unsupervised` yet.
pub(crate) fn autonomy_route(
    autonomy: AutonomyLevel,
    scope: &ApprovalScope,
    coordinator_can_approve: bool,
) -> AutonomyRoute {
    match scope {
        ApprovalScope::HardDeny(reason) => AutonomyRoute::HardDeny(reason.clone()),
        ApprovalScope::HumanOnly(reason) => AutonomyRoute::HumanOnly {
            reason: reason.clone(),
            converted: false,
        },
        ApprovalScope::Coordinator => match autonomy {
            AutonomyLevel::AskAlways => AutonomyRoute::HumanOnly {
                reason: "ask_always: chỉ người duyệt".to_string(),
                converted: true,
            },
            AutonomyLevel::AutoInsidePolicy | AutonomyLevel::Unsupervised => {
                if coordinator_can_approve {
                    AutonomyRoute::Judge
                } else {
                    AutonomyRoute::HumanOnly {
                        reason: "coordinator_can_approve=false: chỉ người duyệt".to_string(),
                        converted: true,
                    }
                }
            }
        },
    }
}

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
    state: &Arc<HostState>,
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

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_policy::{PathFacts, Shell};

    fn root() -> CanonicalPath {
        CanonicalPath::new("/ws")
    }

    fn delete_action(path: &str, inside: bool, secret: bool) -> Action {
        Action::DeleteFile {
            path: CanonicalPath::new(path),
            facts: PathFacts {
                inside_workspace: inside,
                is_secret: secret,
                is_protected: false,
            },
        }
    }

    fn read_action(path: &str) -> Action {
        Action::ReadFile {
            path: CanonicalPath::new(path),
            facts: PathFacts {
                inside_workspace: true,
                is_secret: false,
                is_protected: false,
            },
        }
    }

    fn run_action(command: &str) -> Action {
        Action::RunCommand {
            command_line: command.to_string(),
            shell: Shell::Bash,
            cwd: PathFacts {
                inside_workspace: true,
                is_secret: false,
                is_protected: false,
            },
            workspace_root: CanonicalPath::new("/ws"),
            secret_dirs: Vec::new(),
            network: false,
        }
    }

    fn ask(category: PermissionCategory) -> Decision {
        Decision::Ask {
            category,
            reason: "reason".to_string(),
            details: vec!["x".to_string()],
        }
    }

    fn ask_decision(
        action: &Action,
        decision: &Decision,
        mcp: &[String],
        acp: &[String],
    ) -> CompanyPendingAsk {
        let args = json!({});
        company_pending_ask(action, decision, &root(), &args, "tool", mcp, acp)
            .expect("not a hard deny")
            .expect("needs an approval")
    }

    #[test]
    fn autonomy_route_matrix_covers_three_levels_and_toggle() {
        let coordinator = ApprovalScope::Coordinator;
        let human = ApprovalScope::HumanOnly("outside workspace".to_string());
        let hard = ApprovalScope::HardDeny("protected".to_string());
        for autonomy in [
            AutonomyLevel::AskAlways,
            AutonomyLevel::AutoInsidePolicy,
            AutonomyLevel::Unsupervised,
        ] {
            assert!(matches!(
                autonomy_route(autonomy, &hard, true),
                AutonomyRoute::HardDeny(_)
            ));
            assert!(matches!(
                autonomy_route(autonomy, &human, true),
                AutonomyRoute::HumanOnly {
                    converted: false,
                    ..
                }
            ));
        }
        // AskAlways: Coordinator asks go to a human even with the toggle on.
        assert!(matches!(
            autonomy_route(AutonomyLevel::AskAlways, &coordinator, true),
            AutonomyRoute::HumanOnly {
                converted: true,
                ..
            }
        ));
        // Auto levels run the G7 judge; Unsupervised has no extra relaxation
        // yet (same route as AutoInsidePolicy).
        for autonomy in [AutonomyLevel::AutoInsidePolicy, AutonomyLevel::Unsupervised] {
            assert!(matches!(
                autonomy_route(autonomy, &coordinator, true),
                AutonomyRoute::Judge
            ));
            assert!(matches!(
                autonomy_route(autonomy, &coordinator, false),
                AutonomyRoute::HumanOnly {
                    converted: true,
                    ..
                }
            ));
        }
    }

    #[test]
    fn company_pending_ask_maps_groups_and_declared_externals() {
        let no_mcp: Vec<String> = Vec::new();
        let no_acp: Vec<String> = Vec::new();
        let args = json!({});

        // Hard deny is an error, never an approval.
        assert!(
            company_pending_ask(
                &delete_action("a.txt", true, false),
                &Decision::Deny {
                    reason: "protected".to_string()
                },
                &root(),
                &args,
                "delete_file",
                &no_mcp,
                &no_acp,
            )
            .is_err()
        );
        // Plain policy Allow runs without an approval.
        assert!(
            company_pending_ask(
                &read_action("src/lib.rs"),
                &Decision::Allow,
                &root(),
                &args,
                "read_file",
                &no_mcp,
                &no_acp,
            )
            .expect("no deny")
            .is_none()
        );
        // Auto-mode block on an Allow becomes a human-only ask (all levels).
        let blocked = ask_decision(
            &read_action(".git-credentials"),
            &Decision::Allow,
            &no_mcp,
            &no_acp,
        );
        assert_eq!(blocked.pending.category, PermissionCategory::SecretFile);
        assert!(matches!(
            blocked.scope,
            ApprovalScope::HumanOnly(ref reason) if reason.contains("auto mode block: secret_read")
        ));
        // Coordinator scope: delete in workspace.
        let delete = ask_decision(
            &delete_action("a.txt", true, false),
            &ask(PermissionCategory::Delete),
            &no_mcp,
            &no_acp,
        );
        assert!(matches!(delete.scope, ApprovalScope::Coordinator));
        // Human-only categories stay human-only.
        for (action, category, expected) in [
            (
                delete_action("outside.txt", false, false),
                PermissionCategory::Delete,
                "outside workspace",
            ),
            (
                delete_action(".env", true, true),
                PermissionCategory::SecretFile,
                "secret file",
            ),
            (
                run_action("git push origin main"),
                PermissionCategory::GitRemoteOrReset,
                "git remote or reset",
            ),
        ] {
            let ask = ask_decision(&action, &ask(category), &no_mcp, &no_acp);
            assert!(
                matches!(ask.scope, ApprovalScope::HumanOnly(ref reason) if reason == expected),
                "{expected}"
            );
        }
        // ACP execute/other (Action::Other + ExternalAgent) stays human-only.
        let acp_other = ask_decision(
            &Action::Other,
            &ask(PermissionCategory::ExternalAgent),
            &no_mcp,
            &no_acp,
        );
        assert!(matches!(
            acp_other.scope,
            ApprovalScope::HumanOnly(ref reason) if reason == "external agent"
        ));

        let mcp_tool = Action::ExternalToolCall {
            server: "docs".into(),
            tool: "search".into(),
            schema_hash: "h".into(),
            read_only_hint: false,
        };
        let mcp = vec!["docs".to_string()];
        // Declared MCP server: Coordinator scope (judge for auto levels).
        let declared_mcp = ask_decision(
            &mcp_tool,
            &ask(PermissionCategory::ExternalAgent),
            &mcp,
            &no_acp,
        );
        assert!(matches!(declared_mcp.scope, ApprovalScope::Coordinator));
        assert!(matches!(
            declared_mcp.effective_decision,
            Decision::Ask {
                category: PermissionCategory::ExternalAgent,
                ..
            }
        ));
        // Undeclared MCP server: human-only (Ask or promoted Allow).
        let undeclared_ask = ask_decision(
            &mcp_tool,
            &ask(PermissionCategory::ExternalAgent),
            &no_mcp,
            &no_acp,
        );
        assert!(matches!(
            undeclared_ask.scope,
            ApprovalScope::HumanOnly(ref reason) if reason == "external tool call"
        ));
        let undeclared_allow = ask_decision(&mcp_tool, &Decision::Allow, &no_mcp, &no_acp);
        assert!(matches!(
            undeclared_allow.scope,
            ApprovalScope::HumanOnly(ref reason) if reason == "external tool call"
        ));
        // Declared read-only MCP Allow runs.
        assert!(
            company_pending_ask(
                &mcp_tool,
                &Decision::Allow,
                &root(),
                &args,
                "mcp",
                &mcp,
                &no_acp,
            )
            .expect("no deny")
            .is_none()
        );

        let spawn_agent = Action::SpawnAgent {
            kind: AgentKind::External("acp:opencode".into()),
            first_use_in_session: true,
        };
        let acp = vec!["opencode".to_string()];
        let declared_agent = ask_decision(
            &spawn_agent,
            &ask(PermissionCategory::ExternalAgent),
            &no_mcp,
            &acp,
        );
        assert!(matches!(declared_agent.scope, ApprovalScope::Coordinator));
        let undeclared_agent = ask_decision(
            &spawn_agent,
            &ask(PermissionCategory::ExternalAgent),
            &no_mcp,
            &no_acp,
        );
        assert!(matches!(
            undeclared_agent.scope,
            ApprovalScope::HumanOnly(ref reason) if reason == "external agent"
        ));
        let undeclared_spawn_allow = ask_decision(&spawn_agent, &Decision::Allow, &no_mcp, &no_acp);
        assert!(matches!(
            undeclared_spawn_allow.scope,
            ApprovalScope::HumanOnly(ref reason) if reason == "external tool call" || reason == "external agent"
        ));
    }

    #[test]
    fn agent_declared_matches_acp_prefix_alias_both_ways() {
        let list = vec!["opencode".to_string()];
        assert!(agent_declared(&list, "opencode"));
        assert!(agent_declared(&list, "acp:opencode"));
        let prefixed = vec!["acp:codex".to_string()];
        assert!(agent_declared(&prefixed, "codex"));
        assert!(agent_declared(&prefixed, "acp:codex"));
        assert!(!agent_declared(&list, "codex"));
    }
}
