//! Rust-side session mode gate in `execute_one` (DES-G5-102, DES-G5-201).
//!
//! Runs after argument parsing and `tool.actions()`, and before hooks and
//! policy evaluation. Default-deny in `plan` and `spec` modes; normal mode
//! passes everything through unchanged.

use std::path::Path;

use serde_json::Value;
use windagent_policy_api::{Action, CanonicalPath};
use windagent_session_api::{SessionMode, ToolKind};

const ALLOWED_LSP_READ_ACTIONS: &[&str] = &[
    "definition",
    "references",
    "hover",
    "symbols",
    "implementation",
    "diagnostics",
];

/// Evaluates whether the current `session_mode` allows running `tool_name`.
///
/// Returns `Ok(())` when allowed, or `Err(reason)` with a short Vietnamese
/// explanation naming the current mode and closest allowed tool (DES-G5-102,
/// DES-G5-201). Never reveals the full allow-list.
pub fn mode_gate_check(
    session_mode: SessionMode,
    tool_name: &str,
    tool_kind: ToolKind,
    parsed_args: &Value,
    actions: &[Action],
    workspace_root: &Path,
) -> Result<(), String> {
    mode_gate_check_with_worker(
        session_mode,
        tool_name,
        tool_kind,
        parsed_args,
        actions,
        workspace_root,
        false,
    )
}

/// Like [`mode_gate_check`], with `worker_can_start` true for an orchestration
/// worker below `max_depth` (such a worker may call `orch_start` for helpers
/// even though its session mode is `Normal`; every other coordinator tool
/// stays blocked outside `SessionMode::Orchestrate`).
#[allow(clippy::too_many_arguments)]
pub fn mode_gate_check_with_worker(
    session_mode: SessionMode,
    tool_name: &str,
    tool_kind: ToolKind,
    parsed_args: &Value,
    actions: &[Action],
    workspace_root: &Path,
    worker_can_start: bool,
) -> Result<(), String> {
    if windagent_agent_api::orchestration::is_orchestration_tool(tool_name)
        && session_mode != SessionMode::Orchestrate
        && !(worker_can_start && tool_name == "orch_start")
    {
        return Err(orchestrate_only_message());
    }
    let Some(mode_label) = mode_label(session_mode) else {
        return Ok(());
    };
    mode_gate_hard_block_with_worker(session_mode, tool_name, tool_kind, worker_can_start)?;
    mode_gate_allow_list(
        mode_label,
        tool_name,
        tool_kind,
        parsed_args,
        actions,
        workspace_root,
    )
}

/// The gate of a session whose permission is read only, in any mode. `plan`
/// and `spec` are stricter already and keep their one exception, the plan
/// file; elsewhere a read-only session may do what those modes may, minus it.
pub fn read_only_check(
    session_mode: SessionMode,
    tool_name: &str,
    tool_kind: ToolKind,
    parsed_args: &Value,
    actions: &[Action],
    workspace_root: &Path,
) -> Result<(), String> {
    let allowed = match session_mode {
        SessionMode::Plan | SessionMode::Spec => true,
        // These two only report: one ends a turn, the other lists workers.
        _ if matches!(tool_name, "submit" | "orch_status") => true,
        _ if tool_name == "write_plan" => false,
        _ => mode_gate_allows(
            SessionMode::Plan,
            tool_name,
            tool_kind,
            parsed_args,
            actions,
            workspace_root,
        ),
    };
    if allowed {
        return Ok(());
    }
    Err(format!(
        "Phiên này chỉ được đọc nên không dùng được {tool_name}. Hãy đọc, tìm kiếm rồi trả lời; nếu cần thay đổi gì, nói rõ để người dùng đổi quyền của phiên."
    ))
}

fn mode_label(session_mode: SessionMode) -> Option<&'static str> {
    match session_mode {
        // Orchestrate passes regular tools like Normal; its coordinator tools
        // (`orch_*`) are gated explicitly before this point.
        SessionMode::Normal | SessionMode::Orchestrate => None,
        // Autonomous qua được mọi tool như Normal; kỷ luật workflow của nó
        // nằm ở gate riêng (P4.3), không phải allow-list của mode gate.
        SessionMode::Autonomous => None,
        SessionMode::Plan => Some("plan"),
        SessionMode::Spec => Some("spec"),
    }
}

/// The part of the mode gate that depends only on the tool name and kind.
/// `execute_one` also consults it when `tool.actions()` rejects the
/// arguments, so a tool the mode blocks is refused with the mode reason and
/// not with an argument error (DES-G5-102).
fn orchestrate_only_message() -> String {
    "Chỉ phiên ở chế độ Điều phối mới dùng được công cụ orch_* (orch_plan, orch_start, orch_status, orch_reply, orch_gate, orch_stop, orch_retry).".to_string()
}

pub fn mode_gate_hard_block(
    session_mode: SessionMode,
    tool_name: &str,
    tool_kind: ToolKind,
) -> Result<(), String> {
    mode_gate_hard_block_with_worker(session_mode, tool_name, tool_kind, false)
}

/// Like [`mode_gate_hard_block`], with the orchestration worker helper
/// exemption for `orch_start` when `worker_can_start` is true.
pub fn mode_gate_hard_block_with_worker(
    session_mode: SessionMode,
    tool_name: &str,
    tool_kind: ToolKind,
    worker_can_start: bool,
) -> Result<(), String> {
    if windagent_agent_api::orchestration::is_orchestration_tool(tool_name)
        && session_mode != SessionMode::Orchestrate
        && !(worker_can_start && tool_name == "orch_start")
    {
        return Err(orchestrate_only_message());
    }
    let Some(mode_label) = mode_label(session_mode) else {
        return Ok(());
    };

    // 1. Hard blocks by name/prefix (covers future M3a tools registered later).
    if tool_name.starts_with("mcp__") {
        return Err(format!(
            "Chế độ {mode_label} không cho phép gọi công cụ MCP ({tool_name}). Hãy dùng các công cụ đọc mã hoặc write_plan."
        ));
    }
    if matches!(
        tool_name,
        "apply_patch" | "edit_file" | "write_file" | "lsp_rename"
    ) {
        return Err(format!(
            "Chế độ {mode_label} không cho phép sửa tệp mã nguồn ({tool_name}). Hãy dùng write_plan để ghi kế hoạch/spec hoặc dùng công cụ đọc để khảo sát."
        ));
    }
    if tool_name == "run_command" {
        return Err(format!(
            "Chế độ {mode_label} không cho phép chạy lệnh shell (run_command). Hãy dùng các công cụ đọc (read_file, glob, grep) để khảo sát."
        ));
    }
    if tool_name == "gui_act" {
        return Err(format!(
            "Chế độ {mode_label} không cho phép điều khiển GUI (gui_act). Hãy dùng gui_observe để chỉ quan sát hoặc các công cụ đọc để khảo sát."
        ));
    }
    if tool_name == "spawn_agent" {
        return Err(format!(
            "Chế độ {mode_label} không cho phép gọi sub-agent (spawn_agent). Hãy dùng các công cụ đọc hoặc write_plan trong phiên hiện tại."
        ));
    }
    if tool_name == "submit_review" && session_mode != SessionMode::Plan {
        return Err(format!(
            "Chế độ {mode_label} không cho phép submit_review; chỉ phiên review company ở chế độ plan mới dùng được."
        ));
    }
    if tool_name.starts_with("browser_") || tool_kind == ToolKind::Browser {
        return Err(format!(
            "Chế độ {mode_label} không cho phép điều khiển trình duyệt ({tool_name}). Hãy dùng web_search hoặc web_fetch nếu cần tra cứu."
        ));
    }
    Ok(())
}

fn mode_gate_allow_list(
    mode_label: &str,
    tool_name: &str,
    tool_kind: ToolKind,
    parsed_args: &Value,
    actions: &[Action],
    workspace_root: &Path,
) -> Result<(), String> {
    // 2. Explicit allow-list shared by `plan` and `spec` modes (DES-G5-201).
    match tool_name {
        "write_plan" => {
            if write_plan_actions_confined(actions, workspace_root) {
                Ok(())
            } else {
                Err(format!(
                    "Chế độ {mode_label} chỉ cho phép write_plan ghi vào thư mục .windagent/plans hoặc .windagent/specs trong workspace."
                ))
            }
        }
        "memory" => {
            let action = parsed_args.get("action").and_then(Value::as_str);
            if action == Some("view") && actions_are_read_only(actions) {
                Ok(())
            } else {
                Err(format!(
                    "Chế độ {mode_label} không cho phép ghi memory. Bạn chỉ có thể dùng memory với action \"view\"."
                ))
            }
        }
        "lsp" => {
            let action = parsed_args.get("action").and_then(Value::as_str);
            if tool_kind == ToolKind::Read
                && actions_are_read_only(actions)
                && action.is_some_and(|a| ALLOWED_LSP_READ_ACTIONS.contains(&a))
            {
                Ok(())
            } else {
                Err(format!(
                    "Chế độ {mode_label} chỉ cho phép các thao tác đọc của lsp (definition, references, hover, symbols, implementation, diagnostics)."
                ))
            }
        }
        "todo_write" | "activate_skill" => {
            if actions_are_read_only(actions) {
                Ok(())
            } else {
                Err(format!(
                    "Chế độ {mode_label} không cho phép thao tác ghi từ {tool_name}."
                ))
            }
        }
        // Company reviewer verdict: only Plan (hard block rejects Spec) and
        // the tool itself requires a bound CompanyReviewService.
        "submit_review" => Ok(()),
        "web_search" | "web_research" => {
            if actions
                .iter()
                .all(|action| matches!(action, Action::WebSearch | Action::Other))
            {
                Ok(())
            } else {
                Err(format!(
                    "Chế độ {mode_label} không cho phép thao tác này từ {tool_name}."
                ))
            }
        }
        "web_fetch" => {
            if actions
                .iter()
                .all(|action| matches!(action, Action::WebFetch { .. } | Action::Other))
            {
                Ok(())
            } else {
                Err(format!(
                    "Chế độ {mode_label} không cho phép thao tác này từ web_fetch."
                ))
            }
        }
        _ => {
            if tool_kind == ToolKind::Read && actions_are_read_only(actions) {
                Ok(())
            } else {
                Err(format!(
                    "Chế độ {mode_label} không cho phép công cụ {tool_name}. Hãy dùng các công cụ đọc hoặc write_plan."
                ))
            }
        }
    }
}

/// Boolean helper matching the DES-G5-102 snippet signature.
#[must_use]
pub fn mode_gate_allows(
    session_mode: SessionMode,
    tool_name: &str,
    tool_kind: ToolKind,
    parsed_args: &Value,
    actions: &[Action],
    workspace_root: &Path,
) -> bool {
    mode_gate_check(
        session_mode,
        tool_name,
        tool_kind,
        parsed_args,
        actions,
        workspace_root,
    )
    .is_ok()
}

fn actions_are_read_only(actions: &[Action]) -> bool {
    actions
        .iter()
        .all(|action| matches!(action, Action::ReadFile { .. } | Action::Other))
}

fn write_plan_actions_confined(actions: &[Action], workspace_root: &Path) -> bool {
    if actions.is_empty() {
        return false;
    }
    let plans_root = CanonicalPath::new(
        &workspace_root
            .join(".windagent")
            .join("plans")
            .to_string_lossy(),
    );
    let specs_root = CanonicalPath::new(
        &workspace_root
            .join(".windagent")
            .join("specs")
            .to_string_lossy(),
    );
    actions.iter().all(|action| match action {
        Action::WriteFile { path, facts } => {
            facts.inside_workspace
                && !facts.is_protected
                && ((path.is_within(&plans_root) && path != &plans_root)
                    || (path.is_within(&specs_root) && path != &specs_root))
        }
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;
    use windagent_policy::{AgentKind, PathFacts, Shell};

    fn root() -> PathBuf {
        PathBuf::from(r"C:\workspace")
    }

    fn write_action(path: &str, inside: bool) -> Action {
        Action::WriteFile {
            path: CanonicalPath::new(path),
            facts: PathFacts {
                inside_workspace: inside,
                is_secret: false,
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

    #[test]
    fn normal_mode_allows_everything() {
        let ws = root();
        assert!(mode_gate_allows(
            SessionMode::Normal,
            "run_command",
            ToolKind::Exec,
            &json!({"command": "echo hi"}),
            &[Action::RunCommand {
                command_line: "echo hi".into(),
                shell: Shell::Cmd,
                cwd: PathFacts {
                    inside_workspace: true,
                    ..Default::default()
                },
                workspace_root: CanonicalPath::new(r"C:\workspace"),
                secret_dirs: Vec::new(),
                network: false,
                checked_read: false,
            }],
            &ws,
        ));
        assert!(mode_gate_allows(
            SessionMode::Normal,
            "mcp__gh__list_issues",
            ToolKind::Other,
            &json!({}),
            &[Action::Other],
            &ws,
        ));
    }

    #[test]
    fn a_read_only_session_reads_and_nothing_else_in_every_mode() {
        let ws = root();
        let check = |mode, name: &str, kind, actions: &[Action]| {
            read_only_check(mode, name, kind, &json!({}), actions, &ws)
        };
        let read = [read_action(r"C:\workspace\src\lib.rs")];
        let write = [write_action(r"C:\workspace\src\lib.rs", true)];
        let plan = [write_action(r"C:\workspace\.windagent\plans\a.md", true)];
        for mode in [
            SessionMode::Normal,
            SessionMode::Autonomous,
            SessionMode::Orchestrate,
        ] {
            assert!(check(mode, "read_file", ToolKind::Read, &read).is_ok());
            assert!(check(mode, "submit", ToolKind::Other, &[Action::Other]).is_ok());
            assert!(check(mode, "orch_status", ToolKind::Other, &[Action::Other]).is_ok());
            for (name, kind, actions) in [
                ("write_file", ToolKind::Edit, &write[..]),
                ("write_plan", ToolKind::Edit, &plan[..]),
                ("run_command", ToolKind::Exec, &[Action::Other][..]),
                ("run_tests", ToolKind::Exec, &[Action::Other][..]),
                ("spawn_agent", ToolKind::Agent, &[Action::Other][..]),
                ("orch_start", ToolKind::Other, &[Action::Other][..]),
                ("mcp__gh__list_issues", ToolKind::Read, &[Action::Other][..]),
                ("browser_open", ToolKind::Browser, &[Action::Other][..]),
                // A reading tool that turns out to write.
                ("read_file", ToolKind::Read, &write[..]),
            ] {
                let reason = check(mode, name, kind, actions).expect_err(name);
                assert!(reason.contains(name), "{reason}");
            }
        }
        assert!(check(SessionMode::Plan, "write_plan", ToolKind::Edit, &plan).is_ok());
    }

    #[test]
    fn autonomous_mode_allows_everything() {
        let ws = root();
        for (name, kind, actions) in [
            ("run_command", ToolKind::Exec, vec![Action::Other]),
            (
                "write_file",
                ToolKind::Edit,
                vec![write_action(r"C:\workspace\src\lib.rs", true)],
            ),
            (
                "edit_file",
                ToolKind::Edit,
                vec![write_action(r"C:\workspace\src\lib.rs", true)],
            ),
            (
                "apply_patch",
                ToolKind::Edit,
                vec![write_action(r"C:\workspace\src\lib.rs", true)],
            ),
            (
                "spawn_agent",
                ToolKind::Agent,
                vec![Action::SpawnAgent {
                    kind: AgentKind::Internal,
                    first_use_in_session: false,
                }],
            ),
            ("browser_open", ToolKind::Browser, vec![Action::Other]),
            ("mcp__gh__list_issues", ToolKind::Other, vec![Action::Other]),
            ("lsp_rename", ToolKind::Edit, vec![Action::Other]),
        ] {
            assert!(
                mode_gate_allows(
                    SessionMode::Autonomous,
                    name,
                    kind,
                    &json!({}),
                    &actions,
                    &ws
                ),
                "{name} must be allowed in Autonomous mode"
            );
            // Hard-block path agrees: the same tools are refused in Plan.
            assert!(
                mode_gate_hard_block(SessionMode::Autonomous, name, kind).is_ok(),
                "{name} must not hard-block in Autonomous mode"
            );
        }
    }

    #[test]
    fn plan_and_spec_modes_enforce_allow_list_including_future_tools() {
        let ws = root();
        for mode in [SessionMode::Plan, SessionMode::Spec] {
            // Allowed read tools
            assert!(mode_gate_allows(
                mode,
                "read_file",
                ToolKind::Read,
                &json!({"path": "src/main.rs"}),
                &[read_action(r"C:\workspace\src\main.rs")],
                &ws,
            ));
            assert!(mode_gate_allows(
                mode,
                "todo_write",
                ToolKind::Other,
                &json!({"items": []}),
                &[Action::Other],
                &ws,
            ));
            assert!(mode_gate_allows(
                mode,
                "activate_skill",
                ToolKind::Read,
                &json!({"name": "rust-style"}),
                &[Action::Other],
                &ws,
            ));
            assert!(mode_gate_allows(
                mode,
                "web_search",
                ToolKind::Search,
                &json!({"query": "rust"}),
                &[Action::WebSearch],
                &ws,
            ));
            assert!(mode_gate_allows(
                mode,
                "web_fetch",
                ToolKind::Net,
                &json!({"url": "https://example.com"}),
                &[Action::WebFetch {
                    url: "https://example.com".into(),
                    resolved_addrs: Vec::new(),
                }],
                &ws,
            ));
            // gui_observe is read-only and allowed; gui_act is blocked below.
            assert!(mode_gate_allows(
                mode,
                "gui_observe",
                ToolKind::Read,
                &json!({"pid": 148}),
                &[Action::Other],
                &ws,
            ));

            // Future LSP tool: read actions allowed, lsp_rename blocked.
            assert!(mode_gate_allows(
                mode,
                "lsp",
                ToolKind::Read,
                &json!({"action": "definition", "path": "src/lib.rs"}),
                &[Action::Other],
                &ws,
            ));
            assert!(!mode_gate_allows(
                mode,
                "lsp",
                ToolKind::Read,
                &json!({"action": "rename"}),
                &[Action::Other],
                &ws,
            ));
            assert!(!mode_gate_allows(
                mode,
                "lsp_rename",
                ToolKind::Edit,
                &json!({"path": "src/lib.rs", "line": 1, "character": 1, "new_name": "b"}),
                &[write_action(r"C:\workspace\src\lib.rs", true)],
                &ws,
            ));

            // Future memory tool: only action == "view" allowed.
            assert!(mode_gate_allows(
                mode,
                "memory",
                ToolKind::Other,
                &json!({"action": "view"}),
                &[Action::Other],
                &ws,
            ));
            for blocked_action in ["add", "update", "remove"] {
                assert!(
                    !mode_gate_allows(
                        mode,
                        "memory",
                        ToolKind::Other,
                        &json!({"action": blocked_action, "text": "x"}),
                        &[Action::Other],
                        &ws,
                    ),
                    "memory {blocked_action} must be blocked in {mode:?}"
                );
            }

            // Future MCP tools: always blocked, even if ToolKind::Read or read_only_hint=true.
            assert!(!mode_gate_allows(
                mode,
                "mcp__github__get_issue",
                ToolKind::Read,
                &json!({}),
                &[Action::ExternalToolCall {
                    server: "github".into(),
                    tool: "get_issue".into(),
                    schema_hash: "abc".into(),
                    read_only_hint: true,
                }],
                &ws,
            ));

            // Edit, exec, spawn, browser tools blocked.
            for (name, kind, actions) in [
                (
                    "edit_file",
                    ToolKind::Edit,
                    vec![write_action(r"C:\workspace\src\lib.rs", true)],
                ),
                (
                    "write_file",
                    ToolKind::Edit,
                    vec![write_action(r"C:\workspace\src\lib.rs", true)],
                ),
                (
                    "apply_patch",
                    ToolKind::Edit,
                    vec![write_action(r"C:\workspace\src\lib.rs", true)],
                ),
                ("run_command", ToolKind::Exec, vec![Action::Other]),
                ("gui_act", ToolKind::Other, vec![Action::Other]),
                (
                    "spawn_agent",
                    ToolKind::Agent,
                    vec![Action::SpawnAgent {
                        kind: AgentKind::Internal,
                        first_use_in_session: false,
                    }],
                ),
                ("browser_open", ToolKind::Browser, vec![Action::Other]),
            ] {
                assert!(
                    !mode_gate_allows(mode, name, kind, &json!({}), &actions, &ws),
                    "{name} must be blocked in {mode:?}"
                );
            }

            // submit_review: Plan allows (service binding checked by the
            // tool), Spec refuses.
            assert_eq!(
                mode_gate_allows(
                    mode,
                    "submit_review",
                    ToolKind::Other,
                    &json!({"verdict": "approved"}),
                    &[Action::Other],
                    &ws,
                ),
                mode == SessionMode::Plan
            );

            // write_plan allowed only inside .windagent/plans or .windagent/specs.
            assert!(mode_gate_allows(
                mode,
                "write_plan",
                ToolKind::Edit,
                &json!({"title": "P", "body": "B"}),
                &[write_action(
                    r"C:\workspace\.windagent\plans\01ABC.md",
                    true
                )],
                &ws,
            ));
            assert!(mode_gate_allows(
                mode,
                "write_plan",
                ToolKind::Edit,
                &json!({"kind": "spec", "spec_id": "s1", "file": "tasks", "content": "- [ ] T1 a"}),
                &[write_action(
                    r"C:\workspace\.windagent\specs\s1\tasks.md",
                    true
                )],
                &ws,
            ));
            assert!(!mode_gate_allows(
                mode,
                "write_plan",
                ToolKind::Edit,
                &json!({"title": "P", "body": "B"}),
                &[write_action(r"C:\workspace\src\main.rs", true)],
                &ws,
            ));
            assert!(!mode_gate_allows(
                mode,
                "write_plan",
                ToolKind::Edit,
                &json!({"title": "P", "body": "B"}),
                &[write_action(r"C:\other\.windagent\plans\a.md", false)],
                &ws,
            ));
        }
    }
    #[test]
    fn orchestration_tools_are_only_allowed_in_orchestrate_mode() {
        let ws = root();
        for mode in [
            SessionMode::Normal,
            SessionMode::Plan,
            SessionMode::Spec,
            SessionMode::Autonomous,
        ] {
            for tool in windagent_agent_api::orchestration::ORCH_COORDINATOR_TOOL_NAMES {
                assert!(
                    !mode_gate_allows(
                        mode,
                        tool,
                        ToolKind::Other,
                        &json!({}),
                        &[Action::Other],
                        &ws
                    ),
                    "{mode:?} must block {tool}"
                );
                assert!(
                    mode_gate_hard_block(mode, tool, ToolKind::Other).is_err(),
                    "{mode:?} hard block must reject {tool}"
                );
            }
        }
        for tool in windagent_agent_api::orchestration::ORCH_COORDINATOR_TOOL_NAMES {
            assert!(
                mode_gate_allows(
                    SessionMode::Orchestrate,
                    tool,
                    ToolKind::Other,
                    &json!({}),
                    &[Action::Other],
                    &ws,
                ),
                "Orchestrate must allow {tool}"
            );
        }
        // Regular tools still pass in Orchestrate like Normal.
        assert!(mode_gate_allows(
            SessionMode::Orchestrate,
            "read_file",
            ToolKind::Read,
            &json!({"path": "a.txt"}),
            &[read_action(r"C:\workspace\a.txt")],
            &ws,
        ));
    }

    #[test]
    fn worker_helper_orch_start_exemption_is_limited_to_orch_start() {
        let ws = root();
        // A worker session runs in Normal mode; below max_depth it may call
        // orch_start and the worker-only tools, never the other coordinator
        // tools.
        assert!(
            mode_gate_check_with_worker(
                SessionMode::Normal,
                "orch_start",
                ToolKind::Other,
                &json!({}),
                &[Action::Other],
                &ws,
                true,
            )
            .is_ok()
        );
        assert!(
            mode_gate_check_with_worker(
                SessionMode::Normal,
                "orch_start",
                ToolKind::Other,
                &json!({}),
                &[Action::Other],
                &ws,
                false,
            )
            .is_err()
        );
        for tool in windagent_agent_api::orchestration::ORCH_COORDINATOR_TOOL_NAMES {
            let allowed = mode_gate_check_with_worker(
                SessionMode::Normal,
                tool,
                ToolKind::Other,
                &json!({}),
                &[Action::Other],
                &ws,
                true,
            )
            .is_ok();
            assert_eq!(allowed, *tool == "orch_start", "{tool}");
        }
        for tool in windagent_agent_api::orchestration::ORCH_WORKER_TOOL_NAMES {
            assert!(
                mode_gate_check_with_worker(
                    SessionMode::Normal,
                    tool,
                    ToolKind::Other,
                    &json!({}),
                    &[Action::Other],
                    &ws,
                    false,
                )
                .is_ok(),
                "worker tool {tool} must pass in Normal mode"
            );
        }
        // The hard-block helper follows the same rule.
        assert!(
            mode_gate_hard_block_with_worker(
                SessionMode::Normal,
                "orch_plan",
                ToolKind::Other,
                true,
            )
            .is_err()
        );
        assert!(
            mode_gate_hard_block_with_worker(
                SessionMode::Normal,
                "orch_start",
                ToolKind::Other,
                true,
            )
            .is_ok()
        );
    }
}
