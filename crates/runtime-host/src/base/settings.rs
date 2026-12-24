//! Settings and the list of workspaces as they are stored in the profile.
//!
//! What a valid value is belongs to the modules that use it: see
//! [`crate::settings_check`].

use std::fs;
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use windagent_disk::ProfileRoot;
use windagent_gateway_api::{Budget, BudgetScope};
use windagent_setting_api::HostSettings;
use windagent_types::{SafeU64, WorkspaceId};
use windagent_workspace_api::StorageMode;

const SETTINGS_FILE: &str = "settings.json";

const WORKSPACES_FILE: &str = "workspaces.json";

/// One workspace as persisted in `config/workspaces.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceRecord {
    pub workspace_id: WorkspaceId,
    pub root: String,
    pub name: String,
    pub storage_mode: StorageMode,
    pub last_opened: i64,
}

pub fn default_settings() -> HostSettings {
    HostSettings {
        default_execution: None,
        host_permission_mode: None,
        safety_judge: None,
        disabled_models: Vec::new(),
        disabled_providers: Vec::new(),
        enabled_paid_models: Vec::new(),
        default_model: None,
        summary_model: None,
        max_steps: SafeU64::new(windagent_agent::session::DEFAULT_MAX_STEPS as u64),
        command_timeout_s: SafeU64::new(120),
        deny_path_globs: Vec::new(),
        deny_command_prefixes: Vec::new(),
        worktree_check_command: None,
        external_agents: Vec::new(),
        acp_agents: Vec::new(),
        budgets: Vec::new(),
        rate_limits: Vec::new(),
        routing: None,
        auto_model: None,
        web_search: None,
        browser: None,
        sandbox: None,
        vm: None,
        agent_vm: None,
        ui_layout: None,
        skills: None,
        mcp_servers: None,
        hooks: None,
        memory: None,
        lsp: None,
        checkpoints: None,
        background: None,
        tray: None,
        context: None,
        company: None,
        orchestration: None,
        git_ai: None,
        look_around: None,
        code_graph: None,
        voice: None,
    }
}

fn settings_path(root: &ProfileRoot) -> PathBuf {
    root.config_dir().join(SETTINGS_FILE)
}

fn workspaces_path(root: &ProfileRoot) -> PathBuf {
    root.config_dir().join(WORKSPACES_FILE)
}

/// A scoped budget without `scope_id` cannot match any spend scope.
pub(crate) fn scoped_budget_without_scope_id(budget: &Budget) -> bool {
    matches!(
        budget.scope,
        BudgetScope::Department | BudgetScope::Project | BudgetScope::Employee | BudgetScope::Task
    ) && budget
        .scope_id
        .as_deref()
        .is_none_or(|scope_id| scope_id.trim().is_empty())
}

/// Top-level keys of [`HostSettings`]. Keys outside this list in
/// `settings.json` are ignored when reading and kept when saving.
const SETTINGS_KEYS: &[&str] = &[
    "default_execution",
    "host_permission_mode",
    "safety_judge",
    "disabled_models",
    "disabled_providers",
    "enabled_paid_models",
    "default_model",
    "summary_model",
    "max_steps",
    "command_timeout_s",
    "deny_path_globs",
    "deny_command_prefixes",
    "worktree_check_command",
    "external_agents",
    "acp_agents",
    "budgets",
    "rate_limits",
    "routing",
    "auto_model",
    "web_search",
    "browser",
    "sandbox",
    "vm",
    "agent_vm",
    "ui_layout",
    "skills",
    "mcp_servers",
    "hooks",
    "memory",
    "lsp",
    "checkpoints",
    "code_graph",
    "background",
    "tray",
    "context",
    "company",
    "orchestration",
    "git_ai",
    "look_around",
    "voice",
];

/// The raw settings file as a JSON object; a missing or unreadable file reads as empty.
#[must_use]
pub fn load_settings_raw(root: &ProfileRoot) -> serde_json::Map<String, serde_json::Value> {
    fs::read_to_string(settings_path(root))
        .ok()
        .and_then(
            |raw| match serde_json::from_str::<serde_json::Value>(&raw) {
                Ok(serde_json::Value::Object(object)) => Some(object),
                _ => None,
            },
        )
        .unwrap_or_default()
}

pub fn load_settings(root: &ProfileRoot) -> HostSettings {
    let path = settings_path(root);
    match fs::read_to_string(&path) {
        Ok(raw) => {
            let known: serde_json::Map<String, serde_json::Value> =
                match serde_json::from_str::<serde_json::Value>(&raw) {
                    Ok(serde_json::Value::Object(object)) => object
                        .into_iter()
                        .filter(|(key, _)| SETTINGS_KEYS.contains(&key.as_str()))
                        .collect(),
                    _ => Default::default(),
                };
            match serde_json::from_value::<HostSettings>(serde_json::Value::Object(known)) {
                Ok(mut settings) => {
                    settings.budgets.retain(|budget| {
                        if scoped_budget_without_scope_id(budget) {
                            eprintln!(
                                "windagent-runtime-host: ignoring budget '{}': scope {:?} requires scope_id",
                                budget.id, budget.scope
                            );
                            false
                        } else {
                            true
                        }
                    });
                    settings
                }
                Err(error) => {
                    eprintln!(
                        "windagent-runtime-host: settings file is invalid ({error}); using defaults"
                    );
                    default_settings()
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => default_settings(),
        Err(error) => {
            eprintln!("windagent-runtime-host: cannot read settings: {error}");
            default_settings()
        }
    }
}

pub fn save_settings(root: &ProfileRoot, settings: &HostSettings) -> io::Result<()> {
    fs::create_dir_all(root.config_dir())?;
    let encoded_settings = serde_json::to_value(settings).map_err(io::Error::other)?;
    let mut object = load_settings_raw(root);
    object.retain(|key, _| !SETTINGS_KEYS.contains(&key.as_str()));
    if let serde_json::Value::Object(known) = encoded_settings {
        object.extend(known);
    }
    let encoded = serde_json::to_string_pretty(&serde_json::Value::Object(object))
        .map_err(io::Error::other)?;
    let path = settings_path(root);
    let temp = path.with_extension("json.tmp");
    fs::write(&temp, encoded)?;
    fs::rename(temp, path)
}

pub(crate) fn load_workspace_records(root: &ProfileRoot) -> Vec<WorkspaceRecord> {
    let path = workspaces_path(root);
    match fs::read_to_string(&path) {
        Ok(raw) => match serde_json::from_str::<Vec<WorkspaceRecord>>(&raw) {
            Ok(records) => records,
            Err(error) => {
                eprintln!("windagent-runtime-host: workspaces file is invalid: {error}");
                Vec::new()
            }
        },
        Err(_) => Vec::new(),
    }
}

pub fn save_workspace_records(root: &ProfileRoot, records: &[WorkspaceRecord]) -> io::Result<()> {
    fs::create_dir_all(root.config_dir())?;
    let encoded = serde_json::to_string_pretty(records).map_err(io::Error::other)?;
    let path = workspaces_path(root);
    let temp = path.with_extension("json.tmp");
    fs::write(&temp, encoded)?;
    fs::rename(temp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_gateway_api::BudgetPeriod;

    #[test]
    fn load_settings_ignores_legacy_scoped_budgets_without_scope_id() {
        let dir = tempfile::tempdir().unwrap();
        let root = ProfileRoot::new(dir.path().join("profile"));
        fs::create_dir_all(root.config_dir()).unwrap();
        let mut settings = default_settings();
        settings.budgets = vec![
            Budget {
                id: "legacy".to_string(),
                scope: BudgetScope::Department,
                provider_id: None,
                scope_id: None,
                period: BudgetPeriod::Day,
                limit_usd: "5".to_string(),
            },
            Budget {
                id: "kept".to_string(),
                scope: BudgetScope::Total,
                provider_id: None,
                scope_id: None,
                period: BudgetPeriod::Day,
                limit_usd: "10".to_string(),
            },
        ];
        fs::write(
            settings_path(&root),
            serde_json::to_string(&settings).unwrap(),
        )
        .unwrap();
        let loaded = load_settings(&root);
        assert_eq!(loaded.budgets.len(), 1);
        assert_eq!(loaded.budgets[0].id, "kept");
    }
}
