//! Credential storage abstraction for MCP env vars, HTTP headers, OAuth tokens
//! and PAT fallbacks (SEC-G5-002, SEC-G5-006, DES-G5-108).
//!
//! Production uses Windows Credential Manager (`crates/foundation/platform/src/cred.rs`);
//! tests inject [`MemoryMcpCredentialStore`] and never touch the OS vault.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use windagent_company_api::ConnectorAccount;
use windagent_redaction::register_secret;

use windagent_platform::supervisor::{EnvCredentialResolver, SupervisorError};

/// Secret storage trait for MCP credentials (OAuth tokens, PATs, env/header refs).
pub trait McpCredentialStore: Send + Sync {
    fn read(&self, target: &str) -> Result<Option<String>, String>;
    fn write(&self, target: &str, secret: &str) -> Result<(), String>;
    fn delete(&self, target: &str) -> Result<(), String>;
    fn exists(&self, target: &str) -> bool {
        matches!(self.read(target), Ok(Some(_)))
    }
}

/// Production store backed by Windows Credential Manager.
#[derive(Debug, Default)]
pub struct PlatformMcpCredentialStore;

impl McpCredentialStore for PlatformMcpCredentialStore {
    fn read(&self, target: &str) -> Result<Option<String>, String> {
        let value = windagent_platform::cred::read(target)
            .map_err(|error| error.to_string())?
            .map(|secret| secret.as_str().to_owned());
        if let Some(secret) = &value {
            register_secret(secret);
        }
        Ok(value)
    }

    fn write(&self, target: &str, secret: &str) -> Result<(), String> {
        register_secret(secret);
        windagent_platform::cred::write(target, secret).map_err(|error| error.to_string())
    }

    fn delete(&self, target: &str) -> Result<(), String> {
        windagent_platform::cred::delete(target).map_err(|error| error.to_string())
    }

    fn exists(&self, target: &str) -> bool {
        windagent_platform::cred::exists(target)
    }
}

/// In-memory credential store for tests and `WINDAGENT_TEST_CREDENTIALS=memory`.
#[derive(Debug, Default)]
pub struct MemoryMcpCredentialStore {
    entries: Mutex<HashMap<String, String>>,
}

impl MemoryMcpCredentialStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl McpCredentialStore for MemoryMcpCredentialStore {
    fn read(&self, target: &str) -> Result<Option<String>, String> {
        let value = self
            .entries
            .lock()
            .map_err(|_| "credential store poisoned".to_string())?
            .get(target)
            .cloned();
        if let Some(secret) = &value {
            register_secret(secret);
        }
        Ok(value)
    }

    fn write(&self, target: &str, secret: &str) -> Result<(), String> {
        register_secret(secret);
        self.entries
            .lock()
            .map_err(|_| "credential store poisoned".to_string())?
            .insert(target.to_string(), secret.to_string());
        Ok(())
    }

    fn delete(&self, target: &str) -> Result<(), String> {
        self.entries
            .lock()
            .map_err(|_| "credential store poisoned".to_string())?
            .remove(target);
        Ok(())
    }

    fn exists(&self, target: &str) -> bool {
        self.entries
            .lock()
            .map(|entries| entries.contains_key(target))
            .unwrap_or(false)
    }
}

/// Bridges an [`McpCredentialStore`] into F2's [`EnvCredentialResolver`] so
/// supervised stdio MCP servers read declared env credentials from the same
/// store (production Credential Manager or mock store in tests).
pub struct SupervisorCredentialAdapter {
    store: Arc<dyn McpCredentialStore>,
}

impl SupervisorCredentialAdapter {
    #[must_use]
    pub fn new(store: Arc<dyn McpCredentialStore>) -> Self {
        Self { store }
    }
}

impl EnvCredentialResolver for SupervisorCredentialAdapter {
    fn read_secret(&self, target: &str) -> Result<Option<String>, SupervisorError> {
        self.store
            .read(target)
            .map_err(SupervisorError::CredentialRead)
    }
}

/// Employee-scoped connector credential context loaded for one session
/// (Phase 8). Only enabled accounts owned by the session employee (or
/// unowned accounts the employee's profile lists) may authorize an
/// employee-scoped credential target.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConnectorCredentialScope {
    pub employee_id: String,
    pub connector_ids: Vec<String>,
    pub accounts: Vec<ConnectorAccount>,
}

/// Canonical employee-scoped credential target for one MCP server variable:
/// `mcp:{employee_id}:{server_id}:{var_lower}`.
#[must_use]
pub fn scoped_connector_target(employee_id: &str, server_id: &str, var_name: &str) -> String {
    format!(
        "mcp:{}:{}:{}",
        employee_id.trim(),
        server_id.trim(),
        var_name.trim().to_ascii_lowercase()
    )
}

/// Account-prefix form accepted for a connector account that grants the
/// whole `(employee, server)` rather than one variable.
#[must_use]
pub fn connector_account_scope_prefix(employee_id: &str, server_id: &str) -> String {
    format!("mcp:{}:{}", employee_id.trim(), server_id.trim())
}

fn account_owned_by(
    account: &ConnectorAccount,
    employee_id: &str,
    connector_ids: &[String],
) -> bool {
    match account.owner_employee.as_ref().map(|id| id.as_str()) {
        Some(owner) => owner == employee_id,
        None => connector_ids.iter().any(|id| id == &account.id),
    }
}

impl ConnectorCredentialScope {
    #[must_use]
    pub fn account_authorizes(&self, server_id: &str, var_name: &str) -> bool {
        if self.employee_id.trim().is_empty() {
            return false;
        }
        let target = scoped_connector_target(&self.employee_id, server_id, var_name);
        let prefix = connector_account_scope_prefix(&self.employee_id, server_id);
        self.accounts.iter().any(|account| {
            account.enabled
                && (account.credential_target == target || account.credential_target == prefix)
                && account_owned_by(account, &self.employee_id, &self.connector_ids)
        })
    }

    /// The employee-scoped target when an enabled owned account authorizes
    /// it, else None (caller falls back to the server-default target).
    #[must_use]
    pub fn scoped_target(&self, server_id: &str, var_name: &str) -> Option<String> {
        self.account_authorizes(server_id, var_name)
            .then(|| scoped_connector_target(&self.employee_id, server_id, var_name))
    }

    /// Employee-scoped target when an enabled owned account authorizes it,
    /// otherwise the existing server-default target.
    #[must_use]
    pub fn target_for(&self, server_id: &str, var_name: &str, fallback_target: &str) -> String {
        self.scoped_target(server_id, var_name)
            .unwrap_or_else(|| fallback_target.to_string())
    }

    /// Whether an enabled account owned by this employee addresses `server_id`
    /// through an employee-scoped credential target.
    #[must_use]
    pub fn has_employee_scoped_credential(&self, server_id: &str) -> bool {
        if self.employee_id.trim().is_empty() {
            return false;
        }
        let prefix = connector_account_scope_prefix(&self.employee_id, server_id);
        let var_prefix = format!("{prefix}:");
        self.accounts.iter().any(|account| {
            account.enabled
                && account_owned_by(account, &self.employee_id, &self.connector_ids)
                && (account.credential_target == prefix
                    || account.credential_target.starts_with(&var_prefix))
        })
    }
}

/// Resolves one MCP credential with employee connector scoping first and
/// the existing server-default target as fallback.
pub fn resolve_scoped_secret(
    credentials: &dyn McpCredentialStore,
    scope: Option<&ConnectorCredentialScope>,
    server_id: &str,
    var_name: &str,
    fallback_target: &str,
) -> Result<Option<String>, String> {
    if let Some(scope) = scope
        && let Some(scoped) = scope.scoped_target(server_id, var_name)
        && let Some(secret) = credentials.read(&scoped)?
    {
        return Ok(Some(secret));
    }
    credentials.read(fallback_target)
}

/// Looks up the stored connector scope for a session employee.
pub trait ConnectorAccountSource: Send + Sync {
    fn scope_for_employee(&self, employee_id: &str) -> Option<ConnectorCredentialScope>;

    /// Employee-scoped OAuth/PAT targets stored for `server_id`, derived from
    /// the stored connector accounts when the credential store cannot enumerate
    /// its targets.
    fn scoped_credential_targets_for_server(&self, server_id: &str) -> Vec<String> {
        let _ = server_id;
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(id: &str, target: &str, owner: Option<&str>, enabled: bool) -> ConnectorAccount {
        ConnectorAccount {
            id: id.to_string(),
            label: format!("Account {id}"),
            kind: "github".to_string(),
            credential_target: target.to_string(),
            owner_employee: owner.map(windagent_types::EmployeeId::from),
            enabled,
        }
    }

    #[test]
    fn employee_account_scope_isolates_employees_and_honours_enabled_and_owner() {
        let creds = MemoryMcpCredentialStore::new();
        let fallback = "WindAgentV2.Dev/mcp.github.api_token";
        let target_a = scoped_connector_target("emp-a", "github", "API_TOKEN");
        let target_b = scoped_connector_target("emp-b", "github", "API_TOKEN");
        assert_eq!(target_a, "mcp:emp-a:github:api_token");
        creds.write(fallback, "global-secret").unwrap();
        creds.write(&target_a, "secret-a").unwrap();
        creds.write(&target_b, "secret-b").unwrap();

        let acct_a = account("acct-a", &target_a, Some("emp-a"), true);
        let acct_b = account("acct-b", &target_b, Some("emp-b"), true);
        let scope_a = ConnectorCredentialScope {
            employee_id: "emp-a".to_string(),
            connector_ids: vec!["acct-a".to_string()],
            accounts: vec![acct_a.clone(), acct_b.clone()],
        };
        let scope_b = ConnectorCredentialScope {
            employee_id: "emp-b".to_string(),
            connector_ids: vec!["acct-b".to_string()],
            accounts: vec![acct_a.clone(), acct_b.clone()],
        };
        assert_eq!(
            resolve_scoped_secret(&creds, Some(&scope_a), "github", "API_TOKEN", fallback).unwrap(),
            Some("secret-a".to_string())
        );
        assert_eq!(
            resolve_scoped_secret(&creds, Some(&scope_b), "github", "API_TOKEN", fallback).unwrap(),
            Some("secret-b".to_string())
        );

        // A must never use B's account even if it lists the id and the
        // target string happens to match A's scoped target.
        let foreign = account("acct-foreign", &target_a, Some("emp-b"), true);
        let scope_a_with_foreign = ConnectorCredentialScope {
            employee_id: "emp-a".to_string(),
            connector_ids: vec!["acct-foreign".to_string()],
            accounts: vec![foreign],
        };
        assert_eq!(
            resolve_scoped_secret(
                &creds,
                Some(&scope_a_with_foreign),
                "github",
                "API_TOKEN",
                fallback,
            )
            .unwrap(),
            Some("global-secret".to_string()),
            "foreign-owned account must not authorize A's scoped target"
        );

        // Disabled account is not resolved: falls back to the default target.
        let disabled = account("acct-a", &target_a, Some("emp-a"), false);
        let scope_disabled = ConnectorCredentialScope {
            employee_id: "emp-a".to_string(),
            connector_ids: vec!["acct-a".to_string()],
            accounts: vec![disabled],
        };
        assert_eq!(
            resolve_scoped_secret(
                &creds,
                Some(&scope_disabled),
                "github",
                "API_TOKEN",
                fallback,
            )
            .unwrap(),
            Some("global-secret".to_string())
        );

        // Prefix-form account authorizes any variable on that server.
        let prefix = connector_account_scope_prefix("emp-a", "github");
        let prefix_account = account("acct-prefix", &prefix, Some("emp-a"), true);
        let scope_prefix = ConnectorCredentialScope {
            employee_id: "emp-a".to_string(),
            connector_ids: vec!["acct-prefix".to_string()],
            accounts: vec![prefix_account],
        };
        assert_eq!(
            resolve_scoped_secret(&creds, Some(&scope_prefix), "github", "API_TOKEN", fallback,)
                .unwrap(),
            Some("secret-a".to_string())
        );

        // No account / no employee context keeps the existing global fallback.
        let scope_empty = ConnectorCredentialScope {
            employee_id: "emp-z".to_string(),
            connector_ids: Vec::new(),
            accounts: Vec::new(),
        };
        assert_eq!(
            resolve_scoped_secret(&creds, Some(&scope_empty), "github", "API_TOKEN", fallback)
                .unwrap(),
            Some("global-secret".to_string())
        );
        assert_eq!(
            resolve_scoped_secret(&creds, None, "github", "API_TOKEN", fallback).unwrap(),
            Some("global-secret".to_string())
        );

        // Authorized account with no scoped secret falls back to the default
        // target; without a default secret the result is None.
        let authorized_no_secret = ConnectorCredentialScope {
            employee_id: "emp-a".to_string(),
            connector_ids: vec!["acct-prefix".to_string()],
            accounts: vec![account(
                "acct-prefix",
                &connector_account_scope_prefix("emp-a", "github"),
                Some("emp-a"),
                true,
            )],
        };
        assert_eq!(
            resolve_scoped_secret(
                &creds,
                Some(&authorized_no_secret),
                "github",
                "OTHER_VAR",
                fallback,
            )
            .unwrap(),
            Some("global-secret".to_string())
        );
        assert_eq!(
            resolve_scoped_secret(&creds, None, "github", "MISSING", "missing-target").unwrap(),
            None
        );
    }
}
