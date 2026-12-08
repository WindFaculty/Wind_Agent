//! WindAgent protocol v3 contract.
//!
//! Rust types in this module are the single source of truth for the JSON Schema
//! (`crates/protocol/schema/protocol.v3.schema.json`) and the generated
//! TypeScript (`apps/desktop/src/generated/protocol.ts`).

pub mod browser;
pub mod budgets;
pub mod changeset;
pub mod codec;
pub mod common;
pub mod credentials;
pub mod error;
pub mod fs;
pub mod host;
pub mod models;
pub mod notification;
pub mod permission;
pub mod session;
pub mod settings;
pub mod usage;
pub mod workspace;

pub use browser::*;
pub use budgets::*;
pub use changeset::*;
pub use codec::{read_frame, write_frame};
pub use common::*;
pub use credentials::*;
pub use error::*;
pub use fs::*;
pub use host::*;
pub use models::*;
pub use notification::*;
pub use permission::*;
pub use session::*;
pub use settings::*;
pub use usage::*;
pub use workspace::*;

use serde::{Deserialize, Serialize};

/// Every method the UI may call on a protocol v3 host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ClientMethod {
    #[serde(rename = "initialize")]
    Initialize,
    #[serde(rename = "shutdown")]
    Shutdown,
    #[serde(rename = "health")]
    Health,
    #[serde(rename = "host/status")]
    HostStatus,
    #[serde(rename = "workspace/open")]
    WorkspaceOpen,
    #[serde(rename = "workspace/close")]
    WorkspaceClose,
    #[serde(rename = "workspace/list")]
    WorkspaceList,
    #[serde(rename = "workspace/set_storage")]
    WorkspaceSetStorage,
    #[serde(rename = "fs/tree")]
    FsTree,
    #[serde(rename = "fs/read")]
    FsRead,
    #[serde(rename = "fs/write")]
    FsWrite,
    #[serde(rename = "fs/search")]
    FsSearch,
    #[serde(rename = "session/new")]
    SessionNew,
    #[serde(rename = "session/list")]
    SessionList,
    #[serde(rename = "session/load")]
    SessionLoad,
    #[serde(rename = "session/prompt")]
    SessionPrompt,
    #[serde(rename = "session/cancel")]
    SessionCancel,
    #[serde(rename = "session/set_model")]
    SessionSetModel,
    #[serde(rename = "session/resume")]
    SessionResume,
    #[serde(rename = "session/compact")]
    SessionCompact,
    #[serde(rename = "session/delete")]
    SessionDelete,
    #[serde(rename = "session/rename")]
    SessionRename,
    #[serde(rename = "permission/respond")]
    PermissionRespond,
    #[serde(rename = "changeset/list")]
    ChangesetList,
    #[serde(rename = "changeset/get")]
    ChangesetGet,
    #[serde(rename = "changeset/review")]
    ChangesetReview,
    #[serde(rename = "models/list")]
    ModelsList,
    #[serde(rename = "models/refresh")]
    ModelsRefresh,
    #[serde(rename = "providers/list")]
    ProvidersList,
    #[serde(rename = "providers/upsert")]
    ProvidersUpsert,
    #[serde(rename = "providers/remove")]
    ProvidersRemove,
    #[serde(rename = "providers/test")]
    ProvidersTest,
    #[serde(rename = "ollama/status")]
    OllamaStatus,
    #[serde(rename = "ollama/pull")]
    OllamaPull,
    #[serde(rename = "budgets/status")]
    BudgetsStatus,
    #[serde(rename = "browser/status")]
    BrowserStatus,
    #[serde(rename = "browser/open_profile")]
    BrowserOpenProfile,
    #[serde(rename = "browser/takeover")]
    BrowserTakeover,
    #[serde(rename = "browser/resume")]
    BrowserResume,
    #[serde(rename = "browser/stop")]
    BrowserStop,
    #[serde(rename = "credentials/prompt")]
    CredentialsPrompt,
    #[serde(rename = "credentials/delete")]
    CredentialsDelete,
    #[serde(rename = "credentials/status")]
    CredentialsStatus,
    #[serde(rename = "usage/summary")]
    UsageSummary,
    #[serde(rename = "settings/get")]
    SettingsGet,
    #[serde(rename = "settings/update")]
    SettingsUpdate,
    #[serde(rename = "agents/list")]
    AgentsList,
    #[serde(rename = "blob/read")]
    BlobRead,
}

impl ClientMethod {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Initialize => INITIALIZE,
            Self::Shutdown => SHUTDOWN,
            Self::Health => HEALTH,
            Self::HostStatus => HOST_STATUS,
            Self::WorkspaceOpen => WORKSPACE_OPEN,
            Self::WorkspaceClose => WORKSPACE_CLOSE,
            Self::WorkspaceList => WORKSPACE_LIST,
            Self::WorkspaceSetStorage => WORKSPACE_SET_STORAGE,
            Self::FsTree => FS_TREE,
            Self::FsRead => FS_READ,
            Self::FsWrite => FS_WRITE,
            Self::FsSearch => FS_SEARCH,
            Self::SessionNew => SESSION_NEW,
            Self::SessionList => SESSION_LIST,
            Self::SessionLoad => SESSION_LOAD,
            Self::SessionPrompt => SESSION_PROMPT,
            Self::SessionCancel => SESSION_CANCEL,
            Self::SessionSetModel => SESSION_SET_MODEL,
            Self::SessionResume => SESSION_RESUME,
            Self::SessionCompact => SESSION_COMPACT,
            Self::SessionDelete => SESSION_DELETE,
            Self::SessionRename => SESSION_RENAME,
            Self::PermissionRespond => PERMISSION_RESPOND,
            Self::ChangesetList => CHANGESET_LIST,
            Self::ChangesetGet => CHANGESET_GET,
            Self::ChangesetReview => CHANGESET_REVIEW,
            Self::ModelsList => MODELS_LIST,
            Self::ModelsRefresh => MODELS_REFRESH,
            Self::ProvidersList => PROVIDERS_LIST,
            Self::ProvidersUpsert => PROVIDERS_UPSERT,
            Self::ProvidersRemove => PROVIDERS_REMOVE,
            Self::ProvidersTest => PROVIDERS_TEST,
            Self::OllamaStatus => OLLAMA_STATUS,
            Self::OllamaPull => OLLAMA_PULL,
            Self::BudgetsStatus => BUDGETS_STATUS,
            Self::BrowserStatus => BROWSER_STATUS,
            Self::BrowserOpenProfile => BROWSER_OPEN_PROFILE,
            Self::BrowserTakeover => BROWSER_TAKEOVER,
            Self::BrowserResume => BROWSER_RESUME,
            Self::BrowserStop => BROWSER_STOP,
            Self::CredentialsPrompt => CREDENTIALS_PROMPT,
            Self::CredentialsDelete => CREDENTIALS_DELETE,
            Self::CredentialsStatus => CREDENTIALS_STATUS,
            Self::UsageSummary => USAGE_SUMMARY,
            Self::SettingsGet => SETTINGS_GET,
            Self::SettingsUpdate => SETTINGS_UPDATE,
            Self::AgentsList => AGENTS_LIST,
            Self::BlobRead => BLOB_READ,
        }
    }

    #[must_use]
    pub const fn capability(&self) -> &'static str {
        capability_for(*self)
    }
}

/// Capability that gates `method`. Host lifecycle methods use the implicit
/// [`IMPLICIT_CAPABILITY`], which is always available and not negotiated.
#[must_use]
pub const fn capability_for(method: ClientMethod) -> &'static str {
    match method {
        ClientMethod::Initialize
        | ClientMethod::Shutdown
        | ClientMethod::Health
        | ClientMethod::HostStatus => IMPLICIT_CAPABILITY,
        ClientMethod::WorkspaceOpen
        | ClientMethod::WorkspaceClose
        | ClientMethod::WorkspaceList
        | ClientMethod::WorkspaceSetStorage => "workspace",
        ClientMethod::FsTree
        | ClientMethod::FsRead
        | ClientMethod::FsWrite
        | ClientMethod::FsSearch => "fs",
        ClientMethod::SessionNew
        | ClientMethod::SessionList
        | ClientMethod::SessionLoad
        | ClientMethod::SessionPrompt
        | ClientMethod::SessionCancel
        | ClientMethod::SessionSetModel
        | ClientMethod::SessionResume
        | ClientMethod::SessionCompact
        | ClientMethod::SessionDelete
        | ClientMethod::SessionRename => "session",
        ClientMethod::PermissionRespond => "permission",
        ClientMethod::ChangesetList
        | ClientMethod::ChangesetGet
        | ClientMethod::ChangesetReview => "changeset",
        ClientMethod::ModelsList
        | ClientMethod::ModelsRefresh
        | ClientMethod::ProvidersList
        | ClientMethod::ProvidersUpsert
        | ClientMethod::ProvidersRemove
        | ClientMethod::ProvidersTest
        | ClientMethod::OllamaStatus
        | ClientMethod::OllamaPull => "models",
        ClientMethod::BudgetsStatus => "usage",
        ClientMethod::BrowserStatus
        | ClientMethod::BrowserOpenProfile
        | ClientMethod::BrowserTakeover
        | ClientMethod::BrowserResume
        | ClientMethod::BrowserStop => "browser",
        ClientMethod::CredentialsPrompt
        | ClientMethod::CredentialsDelete
        | ClientMethod::CredentialsStatus => "credentials",
        ClientMethod::UsageSummary => "usage",
        ClientMethod::SettingsGet | ClientMethod::SettingsUpdate => "settings",
        ClientMethod::AgentsList => "agents",
        ClientMethod::BlobRead => "blob",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_client_method_has_a_unique_name_and_a_known_capability() {
        let methods = [
            ClientMethod::Initialize,
            ClientMethod::Shutdown,
            ClientMethod::Health,
            ClientMethod::HostStatus,
            ClientMethod::WorkspaceOpen,
            ClientMethod::WorkspaceClose,
            ClientMethod::WorkspaceList,
            ClientMethod::WorkspaceSetStorage,
            ClientMethod::FsTree,
            ClientMethod::FsRead,
            ClientMethod::FsWrite,
            ClientMethod::FsSearch,
            ClientMethod::SessionNew,
            ClientMethod::SessionList,
            ClientMethod::SessionLoad,
            ClientMethod::SessionPrompt,
            ClientMethod::SessionCancel,
            ClientMethod::SessionSetModel,
            ClientMethod::SessionResume,
            ClientMethod::SessionCompact,
            ClientMethod::SessionDelete,
            ClientMethod::SessionRename,
            ClientMethod::PermissionRespond,
            ClientMethod::ChangesetList,
            ClientMethod::ChangesetGet,
            ClientMethod::ChangesetReview,
            ClientMethod::ModelsList,
            ClientMethod::ModelsRefresh,
            ClientMethod::ProvidersList,
            ClientMethod::ProvidersUpsert,
            ClientMethod::ProvidersRemove,
            ClientMethod::ProvidersTest,
            ClientMethod::OllamaStatus,
            ClientMethod::OllamaPull,
            ClientMethod::BudgetsStatus,
            ClientMethod::BrowserStatus,
            ClientMethod::BrowserOpenProfile,
            ClientMethod::BrowserTakeover,
            ClientMethod::BrowserResume,
            ClientMethod::BrowserStop,
            ClientMethod::CredentialsPrompt,
            ClientMethod::CredentialsDelete,
            ClientMethod::CredentialsStatus,
            ClientMethod::UsageSummary,
            ClientMethod::SettingsGet,
            ClientMethod::SettingsUpdate,
            ClientMethod::AgentsList,
            ClientMethod::BlobRead,
        ];
        let mut names = std::collections::HashSet::new();
        for method in methods {
            assert!(
                names.insert(method.as_str()),
                "duplicate {}",
                method.as_str()
            );
            let capability = capability_for(method);
            assert_eq!(capability_for(method), method.capability());
            assert!(
                capability == IMPLICIT_CAPABILITY || CAPABILITIES.contains(&capability),
                "unknown capability {capability} for {}",
                method.as_str()
            );
        }
        assert_eq!(names.len(), 48);
    }
}
