//! Pure policy logic for WindAgent M1 (MOD-TOOL-001 policy part).
//!
//! Everything in this crate is a function of its inputs: the caller computes
//! path facts (containment, secret and protected flags) and resolved network
//! addresses before calling [`evaluate`]. File contents, model output and web
//! pages never reach this crate, so prompt injection cannot change a decision.
//!
//! Rule order follows SEC-G3-001: hard rules, then the user deny list, then the
//! ask list, then allow.
//!
//! # Command classifier mapping
//!
//! [`command::classify`] detects the ask-list groups of SEC-G3-002 (delete,
//! install/download, outside workspace, git remote/reset, secret files).
//! Encoded or dynamic commands (`-EncodedCommand`/`-enc`/`-e`, `iex`,
//! `Invoke-Expression`, `Start-Process`, `cmd /c` with an empty body) cannot be
//! analysed for scope, so they map to the `outside_workspace` category with the
//! fixed reason [`command::DYNAMIC_COMMAND_REASON`] because protocol v3 has no
//! dedicated category. Nested `cmd /c` and `powershell -Command` bodies that can
//! be parsed are classified recursively instead. The classifier is best-effort;
//! the Job Object and the audit log are the backstop (SEC-G3-002).

pub mod ask;
pub mod auto_deny;
pub mod command;
pub mod company;
pub mod decision;
pub mod git_guard;

use windagent_desktop_api::BrowserTargetFacts;

pub use auto_deny::{auto_mode_block, is_browser_submit, payment_keyword};
pub use command::{
    DYNAMIC_COMMAND_REASON, classify, expand_statements, is_read_only_command,
    plain_read_statements,
};
pub use decision::{evaluate, matches_submit_keyword};
pub use windagent_policy_api::{
    Action, AgentKind, AutoDeny, BrowserActionKind, CanonicalPath, Classification, CommandContext,
    CommandMatch, Decision, GitGuard, PathFacts, Policy, Rules, SandboxBackend, Shell, action_hash,
    is_protected_path, is_secret_file_name, is_secret_path, prints_changes, sandbox_backend,
};

/// The rules in this crate.
pub struct BuiltinPolicy;

impl Policy for BuiltinPolicy {
    fn evaluate(&self, action: &Action, rules: &Rules) -> Decision {
        evaluate(action, rules)
    }

    fn auto_block(&self, action: &Action) -> Option<AutoDeny> {
        auto_mode_block(action)
    }

    fn classify(&self, line: &str, shell: Shell, context: &CommandContext<'_>) -> Classification {
        classify(line, shell, context)
    }

    fn is_read_only(&self, line: &str, shell: Shell, context: &CommandContext<'_>) -> bool {
        is_read_only_command(line, shell, context)
    }

    fn plain_reads(
        &self,
        line: &str,
        shell: Shell,
        context: &CommandContext<'_>,
    ) -> Option<Vec<Vec<String>>> {
        plain_read_statements(line, shell, context)
    }

    fn submits(&self, kind: BrowserActionKind, target: &BrowserTargetFacts) -> bool {
        is_browser_submit(kind, target)
    }
}
