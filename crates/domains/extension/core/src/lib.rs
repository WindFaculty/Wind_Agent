//! What a user adds to the agent: skills, hooks, MCP servers and external
//! agents. [`Extension`] is the whole of it for the program around it, which
//! answers through [`ExtensionHost`].

use std::sync::Arc;

use windagent_db::DbError;
use windagent_disk::ProfileRoot;
use windagent_extension_api::McpServerConfig;
use windagent_platform::supervisor::ProcessSupervisor;
use windagent_types::Profile;

mod db;
pub mod hooks;
mod host;
pub mod mcp;
pub mod skills;

pub use host::{ExtensionAudit, ExtensionHost, McpServersChange, SkillSettingChange};
pub use skills::SkillManager;

use db::Store;
use hooks::HookApprovalStore;
use mcp::approvals::McpApprovalStore;
use mcp::credentials::McpCredentialStore;
use mcp::{McpAudit, McpManager};

const DATABASE_FILE: &str = "extension.sqlite";

/// What [`Extension::open`] needs.
pub struct ExtensionParts {
    pub profile: Profile,
    pub profile_root: ProfileRoot,
    pub host: Arc<dyn ExtensionHost>,
    pub skills: SkillManager,
    /// Runs hooks and local MCP servers.
    pub supervisor: Arc<ProcessSupervisor>,
    pub credentials: Arc<dyn McpCredentialStore>,
    pub mcp_servers: Vec<McpServerConfig>,
}

/// Skills, hooks, MCP servers and external agents of one profile.
pub struct Extension {
    pub(crate) profile: Profile,
    pub(crate) profile_root: ProfileRoot,
    pub(crate) host: Arc<dyn ExtensionHost>,
    pub(crate) skills: SkillManager,
    pub(crate) store: Store,
    pub(crate) supervisor: Arc<ProcessSupervisor>,
    pub(crate) hook_approvals: HookApprovalStore,
    pub(crate) credentials: Arc<dyn McpCredentialStore>,
    pub(crate) mcp: Arc<McpManager>,
    /// Held while the list of MCP servers changes.
    pub(crate) mcp_changes: tokio::sync::Mutex<()>,
}

impl Extension {
    pub fn open(parts: ExtensionParts) -> Result<Arc<Self>, DbError> {
        let ExtensionParts {
            profile,
            profile_root,
            host,
            skills,
            supervisor,
            credentials,
            mcp_servers,
        } = parts;
        let store = Store::open(&profile_root.root().join(DATABASE_FILE))?;
        let audit: McpAudit = {
            let host = Arc::clone(&host);
            Arc::new(move |data| host.audit(ExtensionAudit::Process, data))
        };
        let mcp = McpManager::new(
            profile,
            Arc::clone(&supervisor),
            Arc::clone(&credentials),
            Arc::new(McpApprovalStore::open(&profile_root.config_dir())),
            Some(audit),
            mcp_servers,
        );
        Ok(Arc::new(Self {
            profile,
            hook_approvals: HookApprovalStore::open(profile_root.hook_approvals_path()),
            profile_root,
            host,
            skills,
            store,
            supervisor,
            credentials,
            mcp,
            mcp_changes: tokio::sync::Mutex::new(()),
        }))
    }

    /// The running MCP servers.
    #[must_use]
    pub fn mcp(&self) -> &Arc<McpManager> {
        &self.mcp
    }

    /// Where the secrets of MCP servers and connectors are.
    #[must_use]
    pub fn credentials(&self) -> &Arc<dyn McpCredentialStore> {
        &self.credentials
    }
}
