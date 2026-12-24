//! What a user adds to the agent: skills, hooks, MCP servers and external
//! agents. [`Extension`] is the whole of it for the program around it, which
//! answers through [`ExtensionHost`]. The pure skill helpers (parsing,
//! discovery, catalog) work on paths and settings alone.

use std::sync::Arc;

use windagent_db::DbError;
use windagent_disk::ProfileRoot;

pub mod bundled_skills;
mod db;
mod hash;
mod host;
pub mod skills;

pub use host::{ExtensionAudit, ExtensionHost, SkillSettingChange};
pub use skills::SkillManager;

use db::Store;

const DATABASE_FILE: &str = "extension.sqlite";

/// Skills, hooks, MCP servers and external agents of one profile.
pub struct Extension {
    pub(crate) profile_root: ProfileRoot,
    pub(crate) host: Arc<dyn ExtensionHost>,
    pub(crate) skills: SkillManager,
    pub(crate) store: Store,
}

impl Extension {
    /// Opens the extension store and the default skill manager.
    pub fn open(
        profile_root: ProfileRoot,
        host: Arc<dyn ExtensionHost>,
    ) -> Result<Arc<Self>, DbError> {
        let skills = SkillManager::new(profile_root.clone());
        Self::open_with_skills(profile_root, host, skills)
    }

    /// Opens with a prepared manager (host tests inject the Git URL policy).
    pub fn open_with_skills(
        profile_root: ProfileRoot,
        host: Arc<dyn ExtensionHost>,
        skills: SkillManager,
    ) -> Result<Arc<Self>, DbError> {
        let store = Store::open(&profile_root.root().join(DATABASE_FILE))?;
        Ok(Arc::new(Self {
            profile_root,
            host,
            skills,
            store,
        }))
    }
}
