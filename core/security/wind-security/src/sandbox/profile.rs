//! Sandbox profiles (G04 §10).

use crate::sandbox::error::SandboxError;
use serde::{Deserialize, Serialize};

/// One of the four MVP profiles. `FullAccess` is never a fallback; it exists
/// only when configuration, authority and policy all explicitly allow it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SandboxProfile {
    ReadOnly,
    WorkspaceWrite,
    NetworkRestricted,
    FullAccess,
}

impl SandboxProfile {
    pub const fn as_str(self) -> &'static str {
        match self {
            SandboxProfile::ReadOnly => "read-only",
            SandboxProfile::WorkspaceWrite => "workspace-write",
            SandboxProfile::NetworkRestricted => "network-restricted",
            SandboxProfile::FullAccess => "full-access",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "read-only" => Some(Self::ReadOnly),
            "workspace-write" => Some(Self::WorkspaceWrite),
            "network-restricted" => Some(Self::NetworkRestricted),
            "full-access" => Some(Self::FullAccess),
            _ => None,
        }
    }

    /// Whether the profile permits workspace mutation at all.
    pub const fn allows_workspace_write(self) -> bool {
        matches!(
            self,
            SandboxProfile::WorkspaceWrite | SandboxProfile::FullAccess
        )
    }

    /// Whether the profile permits network egress.
    pub const fn allows_network(self) -> bool {
        matches!(self, SandboxProfile::FullAccess)
    }

    /// Whether the profile is an explicit opt-in.
    pub const fn is_explicit_opt_in(self) -> bool {
        matches!(self, SandboxProfile::FullAccess)
    }
}

/// Parsed `sandbox.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SandboxConfig {
    /// Default profile for tool operations.
    pub default_profile: String,
    /// Profile used for process executions explicitly.
    #[serde(default)]
    pub process_profile: Option<String>,
    /// Full access is denied unless this flag is explicitly true.
    #[serde(default)]
    pub allow_full_access: bool,
    /// Require OS-level process filesystem isolation (AppContainer) for
    /// process executions. When unavailable the operation fails closed.
    #[serde(default)]
    pub require_process_isolation: bool,
    /// Require OS-level network restriction for network effects.
    #[serde(default)]
    pub require_network_isolation: bool,
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            default_profile: "workspace-write".to_string(),
            process_profile: None,
            allow_full_access: false,
            // Fail closed by default (G04-06): process operations require OS
            // isolation and network effects require OS network restriction.
            // Disabling these is an explicit opt-out, never a fallback.
            require_process_isolation: true,
            require_network_isolation: true,
        }
    }
}

impl SandboxConfig {
    pub fn from_toml(text: &str) -> Result<Self, SandboxError> {
        toml::from_str(text).map_err(|error| SandboxError::InvalidConfig(error.to_string()))
    }

    pub fn validate(&self) -> Result<(), SandboxError> {
        let default = SandboxProfile::parse(&self.default_profile).ok_or_else(|| {
            SandboxError::InvalidConfig(format!(
                "unknown default_profile {:?}",
                self.default_profile
            ))
        })?;
        if default.is_explicit_opt_in() && !self.allow_full_access {
            return Err(SandboxError::InvalidConfig(
                "full-access default requires allow_full_access = true".to_string(),
            ));
        }
        if let Some(process) = &self.process_profile {
            let parsed = SandboxProfile::parse(process).ok_or_else(|| {
                SandboxError::InvalidConfig(format!("unknown process_profile {process:?}"))
            })?;
            if parsed.is_explicit_opt_in() && !self.allow_full_access {
                return Err(SandboxError::InvalidConfig(
                    "full-access process_profile requires allow_full_access = true".to_string(),
                ));
            }
        }
        Ok(())
    }

    pub fn default_profile(&self) -> SandboxProfile {
        SandboxProfile::parse(&self.default_profile).unwrap_or(SandboxProfile::WorkspaceWrite)
    }

    pub fn process_profile(&self) -> SandboxProfile {
        self.process_profile
            .as_deref()
            .and_then(SandboxProfile::parse)
            .unwrap_or_else(|| self.default_profile())
    }
}
