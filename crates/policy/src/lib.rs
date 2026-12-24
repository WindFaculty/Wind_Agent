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

pub mod action;
pub mod auto_deny;
pub use auto_deny::{AutoDeny, auto_mode_block, is_browser_submit, payment_keyword};
pub mod command;
pub mod decision;
pub mod git_guard;
pub mod net;
pub mod secret;
pub mod token;

pub use action::{
    Action, AgentKind, BrowserActionKind, BrowserTargetFacts, CanonicalPath, PathFacts, Shell,
    action_hash, canonical_schema_hash, is_protected_path,
};
pub use command::{
    Classification, CommandContext, CommandMatch, DYNAMIC_COMMAND_REASON, SandboxBackend, classify,
    expand_statements, is_read_only_command, plain_read_statements, prints_changes,
    sandbox_backend,
};
pub use decision::{Decision, McpApprovalKey, Rules, evaluate, matches_submit_keyword};
pub use git_guard::GitGuard;
pub use net::{IpClass, classify_ip};
pub use secret::{is_secret_file_name, is_secret_path};
pub use token::{ApprovalToken, ApprovalTokens, TokenError};
