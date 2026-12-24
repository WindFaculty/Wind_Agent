use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PermissionCategory {
    BashJobOnly,
    Delete,
    InstallOrDownload,
    OutsideWorkspace,
    GitRemoteOrReset,
    SecretFile,
    ExternalAgent,
    PrivateNetwork,
    BrowserSubmit,
    BrowserCredential,
    BrowserDownload,
    Budget,
    /// Reading or acting on a Windows application for a worker.
    DesktopControl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PermissionDecision {
    AllowOnce,
    Deny,
}
