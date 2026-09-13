//! OS confinement policy attached to one managed process.
//!
//! The policy is data: the launcher decides how to enforce it, and a mechanism
//! that cannot be enforced must fail the launch instead of falling back to an
//! unrestricted spawn.

/// How the OS confines a spawned process.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, Default)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ProcessSandbox {
    /// No OS confinement. Reachable only through explicit full access.
    #[default]
    None,
    /// AppContainer with a granted filesystem surface and no network.
    AppContainer(AppContainerPolicy),
}

/// Filesystem/network surface of one AppContainer launch.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppContainerPolicy {
    /// Canonical workspace root. Writes are denied unless `workspace_write`.
    pub workspace_root: std::path::PathBuf,
    pub workspace_write: bool,
    pub network_allowed: bool,
    /// Additional canonical roots the process may read (toolchains, scratch).
    #[serde(default)]
    pub read_roots: Vec<std::path::PathBuf>,
}
