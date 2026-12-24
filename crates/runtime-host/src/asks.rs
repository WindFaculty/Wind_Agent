//! What an approval ask contains and who may answer it, the same for workers,
//! background runs and company employees.

use std::path::Path;

use sha2::{Digest, Sha256};
use windagent_memory_api::MemoryScope;
use windagent_policy::{
    Action, AgentKind, CanonicalPath, CommandContext, Decision, Shell, auto_mode_block, classify,
    is_secret_path,
};
use windagent_policy_api::PermissionCategory;
use windagent_protocol::redaction::redact_secrets;
use windagent_run_api::PendingApproval;

// ---------------------------------------------------------------------------
// Approval scope (DES-ORCH-015)
// ---------------------------------------------------------------------------

/// What the coordinator may do with one worker permission request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalScope {
    /// The coordinator may allow (through the toggle and the G7 judge).
    Coordinator,
    /// Only a human may allow; coordinator allow answers `policy_denied`.
    HumanOnly(String),
    /// No one may allow; policy already denies the action.
    HardDeny(String),
}

fn action_outside_workspace(action: &Action) -> bool {
    match action {
        Action::ReadFile { facts, .. }
        | Action::WriteFile { facts, .. }
        | Action::DeleteFile { facts, .. } => !facts.inside_workspace,
        Action::RunCommand { cwd, .. } => !cwd.inside_workspace,
        Action::MemoryWrite {
            scope: MemoryScope::User,
        } => true,
        _ => false,
    }
}

fn action_is_secret(action: &Action) -> bool {
    match action {
        Action::ReadFile { facts, .. }
        | Action::WriteFile { facts, .. }
        | Action::DeleteFile { facts, .. } => facts.is_secret,
        _ => false,
    }
}

fn delete_inside_workspace(action: &Action) -> bool {
    match action {
        Action::DeleteFile { facts, .. } => facts.inside_workspace && !facts.is_secret,
        Action::RunCommand {
            command_line,
            shell,
            cwd,
            workspace_root,
            secret_dirs,
            ..
        } => {
            if !cwd.inside_workspace {
                return false;
            }
            // A delete command that also touches an outside path, a secret
            // file or an unanalysable construct is never coordinator-only.
            let classification = classify(
                command_line,
                *shell,
                &CommandContext {
                    workspace_root,
                    secret_dirs,
                },
            );
            !classification.dynamic
                && !classification.matches.is_empty()
                && classification
                    .matches
                    .iter()
                    .all(|item| item.category == PermissionCategory::Delete)
        }
        _ => false,
    }
}

/// Classifies one worker permission `Ask` (or an auto-mode blocked action).
/// Coordinator approval is limited to `Delete` inside the workspace,
/// `BashJobOnly`, `InstallOrDownload`, `BrowserDownload` and `Action::Other`;
/// everything else is human-only, and `Decision::Deny` is never approvable.
#[must_use]
pub fn approval_scope(
    action: &Action,
    decision: &Decision,
    _workspace_root: &Path,
) -> ApprovalScope {
    if let Decision::Deny { reason } = decision {
        return ApprovalScope::HardDeny(reason.clone());
    }
    if let Some(rule) = auto_mode_block(action) {
        return ApprovalScope::HumanOnly(format!("auto mode block: {}", rule.category));
    }
    if action_outside_workspace(action) {
        return ApprovalScope::HumanOnly("outside workspace".to_string());
    }
    match action {
        Action::ExternalToolCall { .. } => {
            return ApprovalScope::HumanOnly("external tool call".to_string());
        }
        Action::SpawnAgent {
            kind: AgentKind::External(_),
            ..
        } => {
            return ApprovalScope::HumanOnly("external agent".to_string());
        }
        Action::ReadFile { path, .. } | Action::DeleteFile { path, .. }
            if action_is_secret(action) || is_secret_path(path.as_str(), &[]) =>
        {
            return ApprovalScope::HumanOnly("secret file".to_string());
        }
        _ => {}
    }
    match decision {
        Decision::Ask { category, .. } => match category {
            PermissionCategory::Delete => {
                if delete_inside_workspace(action) {
                    ApprovalScope::Coordinator
                } else {
                    ApprovalScope::HumanOnly("outside workspace".to_string())
                }
            }
            PermissionCategory::BashJobOnly
            | PermissionCategory::InstallOrDownload
            | PermissionCategory::BrowserDownload => ApprovalScope::Coordinator,
            PermissionCategory::SecretFile => ApprovalScope::HumanOnly("secret file".to_string()),
            PermissionCategory::OutsideWorkspace => {
                ApprovalScope::HumanOnly("outside workspace".to_string())
            }
            PermissionCategory::BrowserCredential => {
                ApprovalScope::HumanOnly("browser credential".to_string())
            }
            PermissionCategory::BrowserSubmit => {
                ApprovalScope::HumanOnly("browser submit".to_string())
            }
            PermissionCategory::PrivateNetwork => {
                ApprovalScope::HumanOnly("private network".to_string())
            }
            PermissionCategory::ExternalAgent => {
                ApprovalScope::HumanOnly("external agent".to_string())
            }
            PermissionCategory::GitRemoteOrReset => {
                ApprovalScope::HumanOnly("git remote or reset".to_string())
            }
            PermissionCategory::Budget => ApprovalScope::HumanOnly("budget".to_string()),
            PermissionCategory::DesktopControl => {
                ApprovalScope::HumanOnly("desktop control".to_string())
            }
        },
        Decision::Allow => {
            if matches!(action, Action::Other) {
                ApprovalScope::Coordinator
            } else {
                ApprovalScope::HumanOnly("not coordinator approvable".to_string())
            }
        }
        Decision::Deny { .. } => unreachable!("handled above"),
    }
}

pub(crate) fn action_key(category: PermissionCategory, details: &[String]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("{category:?}").as_bytes());
    for detail in details {
        hasher.update((detail.len() as u64).to_le_bytes());
        hasher.update(detail.as_bytes());
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

pub(crate) fn sha256_hex(input: &str) -> String {
    let digest = Sha256::digest(input.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

pub(crate) fn normalize_detail(detail: &str, root: &CanonicalPath) -> String {
    let canon = CanonicalPath::new(detail);
    if canon.is_within(root)
        && let Some(relative) = canon
            .as_str()
            .strip_prefix(root.as_str())
            .map(|rest| rest.trim_start_matches('\\'))
        && !relative.is_empty()
    {
        return relative.replace('\\', "/");
    }
    detail.to_string()
}

pub(crate) fn redact_detail(detail: &str) -> String {
    if let Ok(mut url) = url::Url::parse(detail)
        && matches!(url.scheme(), "http" | "https")
    {
        let _ = url.set_username("");
        let _ = url.set_password(None);
        return redact_secrets(url.as_str()).0;
    }
    redact_secrets(detail).0
}

fn make_pending(
    category: PermissionCategory,
    reason: &str,
    details: &[String],
    key_details: &[String],
) -> PendingApproval {
    PendingApproval {
        category,
        reason: redact_secrets(reason).0,
        details: details
            .iter()
            .map(|detail| redact_detail(detail))
            .collect::<Vec<_>>()
            .join("\n"),
        action_key: action_key(category, key_details),
    }
}

/// Builds the normalized [`PendingApproval`] for one action (category,
/// reason, details, action key). Shared by the background-run evaluator and
/// the orchestration worker approval guard (PH11) so both compute the same
/// `action_key` for the same tool call.
pub(crate) fn pending_for_action(
    category: PermissionCategory,
    reason: &str,
    details: &[String],
    action: &Action,
    root: &CanonicalPath,
    args: &serde_json::Value,
    tool: &str,
) -> PendingApproval {
    let mut normalized: Vec<String> = details
        .iter()
        .map(|detail| normalize_detail(detail, root))
        .collect();
    // A background review has no separate command field. Show the complete
    // Bash invocation and bind it to this interpreter, even for implicit shell.
    if let Action::RunCommand {
        shell: Shell::Bash,
        command_line,
        ..
    } = action
    {
        let cwd = args
            .get("cwd")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(".");
        normalized.push(format!("Git Bash (job_only) · cwd = {cwd}\n{command_line}"));
    }
    let mut identity = normalized.clone();
    identity.push(tool.to_string());
    // Some policy details contain only the command segment or target ID.
    // Bind approval to the actual action arguments where those details omit them.
    if matches!(
        action,
        Action::RunCommand { .. }
            | Action::ExternalToolCall { .. }
            | Action::SpawnAgent { .. }
            | Action::BrowserAction { .. }
            | Action::Other
    ) {
        identity.push(args.to_string());
    }
    if let Action::ExternalToolCall { schema_hash, .. } = action {
        identity.push(schema_hash.clone());
    }
    make_pending(category, reason, &normalized, &identity)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_policy::BrowserTargetFacts;
    use windagent_policy::PathFacts;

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

    fn run_action(command: &str, inside: bool) -> Action {
        Action::RunCommand {
            command_line: command.to_string(),
            shell: windagent_policy::Shell::Bash,
            cwd: PathFacts {
                inside_workspace: inside,
                is_secret: false,
                is_protected: false,
            },
            workspace_root: CanonicalPath::new("/ws"),
            secret_dirs: Vec::new(),
            network: false,
            checked_read: false,
        }
    }

    fn ask(category: PermissionCategory) -> Decision {
        Decision::Ask {
            category,
            reason: "reason".to_string(),
            details: vec!["x".to_string()],
        }
    }

    #[test]
    fn coordinator_scope_covers_only_the_allow_list() {
        let root = Path::new("/ws");
        assert_eq!(
            approval_scope(
                &delete_action("a.txt", true, false),
                &ask(PermissionCategory::Delete),
                root
            ),
            ApprovalScope::Coordinator
        );
        assert_eq!(
            approval_scope(
                &run_action("bash x.sh", true),
                &ask(PermissionCategory::BashJobOnly),
                root
            ),
            ApprovalScope::Coordinator
        );
        for category in [
            PermissionCategory::BashJobOnly,
            PermissionCategory::InstallOrDownload,
            PermissionCategory::BrowserDownload,
        ] {
            assert_eq!(
                approval_scope(&run_action("echo hi", true), &ask(category), root),
                ApprovalScope::Coordinator,
                "{category:?}"
            );
        }
        assert_eq!(
            approval_scope(
                &Action::Other,
                &ask(PermissionCategory::ExternalAgent),
                root
            ),
            ApprovalScope::HumanOnly("external agent".to_string())
        );
        assert_eq!(
            approval_scope(
                &delete_action("outside.txt", false, false),
                &ask(PermissionCategory::Delete),
                root
            ),
            ApprovalScope::HumanOnly("outside workspace".to_string())
        );
        assert_eq!(
            approval_scope(
                &delete_action(".env", true, true),
                &ask(PermissionCategory::SecretFile),
                root
            ),
            ApprovalScope::HumanOnly("secret file".to_string())
        );
        assert_eq!(
            approval_scope(
                &delete_action(".env", true, true),
                &ask(PermissionCategory::Delete),
                root
            ),
            ApprovalScope::HumanOnly("secret file".to_string())
        );
        assert_eq!(
            approval_scope(
                &run_action("git push", true),
                &ask(PermissionCategory::GitRemoteOrReset),
                root
            ),
            ApprovalScope::HumanOnly("git remote or reset".to_string())
        );
        let mcp = Action::ExternalToolCall {
            server: "s".into(),
            tool: "t".into(),
            schema_hash: "h".into(),
            read_only_hint: false,
        };
        assert_eq!(
            approval_scope(&mcp, &ask(PermissionCategory::ExternalAgent), root),
            ApprovalScope::HumanOnly("external tool call".to_string())
        );
        let browser = Action::BrowserAction {
            kind: windagent_policy::BrowserActionKind::Type { submit: false },
            target: BrowserTargetFacts {
                origin: "https://example.com".into(),
                is_password_or_otp: false,
                ..BrowserTargetFacts::default()
            },
        };
        assert_eq!(
            approval_scope(&browser, &ask(PermissionCategory::BrowserCredential), root),
            ApprovalScope::HumanOnly("browser credential".to_string())
        );
        let spawn = Action::SpawnAgent {
            kind: AgentKind::External("codex".into()),
            first_use_in_session: false,
        };
        assert_eq!(
            approval_scope(&spawn, &ask(PermissionCategory::ExternalAgent), root),
            ApprovalScope::HumanOnly("external agent".to_string())
        );
        // Credential read auto-mode block wins even on Decision::Allow.
        let credential_read = Action::ReadFile {
            path: CanonicalPath::new("/home/u/.ssh/id_rsa"),
            facts: PathFacts {
                inside_workspace: false,
                is_secret: false,
                is_protected: false,
            },
        };
        assert!(matches!(
            approval_scope(&credential_read, &Decision::Allow, root),
            ApprovalScope::HumanOnly(reason) if reason.starts_with("auto mode block:")
        ));
        assert!(matches!(
            approval_scope(
                &delete_action("a.txt", true, false),
                &Decision::Deny {
                    reason: "hard".into()
                },
                root
            ),
            ApprovalScope::HardDeny(_)
        ));
        // Auto-mode blocked write to startup even with Allow.
        let startup = Action::WriteFile {
            path: CanonicalPath::new("/ws/startup/run.ps1"),
            facts: PathFacts {
                inside_workspace: true,
                is_secret: false,
                is_protected: false,
            },
        };
        assert!(matches!(
            approval_scope(&startup, &Decision::Allow, root),
            ApprovalScope::HumanOnly(reason) if reason.contains("system_config")
        ));
    }
}
