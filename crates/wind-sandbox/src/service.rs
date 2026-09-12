//! Sandbox preflight: turn a profile into an enforceable plan or fail closed.

use crate::capability::SandboxCapabilities;
use crate::error::SandboxError;
use crate::profile::{SandboxConfig, SandboxProfile};
use serde::{Deserialize, Serialize};
use wind_contracts::tool::SideEffectClass;

/// How a profile is actually enforced for one operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EnforcementMechanism {
    /// Canonical path resolution and scope validation (G04-02).
    PathAuthority,
    /// Owned process tree terminated as a unit (Job Object).
    ProcessTreeJobObject,
    /// OS isolation for spawned processes (AppContainer).
    AppContainer,
    /// Explicit opt-in with no additional restriction.
    ExplicitFullAccess,
}

/// The enforceable plan for one operation. Absence of OS enforcement is never
/// represented here — that is an unsupported profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SandboxPlan {
    pub profile: SandboxProfile,
    pub mechanisms: Vec<EnforcementMechanism>,
    pub workspace_write: bool,
    pub network_allowed: bool,
    /// True when the OS (not the tool) confines filesystem writes.
    pub os_filesystem_isolation: bool,
}

impl SandboxPlan {
    /// True when an OS AppContainer is part of the enforceable mechanism list.
    /// The process launcher must apply it; a plan that advertises AppContainer
    /// but does not enforce it must never be produced.
    pub fn appcontainer_enforced(&self) -> bool {
        self.mechanisms
            .contains(&EnforcementMechanism::AppContainer)
    }

    /// True when only in-process path authority plus a job object confine the
    /// operation. This is only reachable through explicit configuration
    /// (`require_process_isolation = false`); it is never a silent fallback.
    pub fn path_authority_only(&self) -> bool {
        !self.appcontainer_enforced()
    }
}

/// Result of preflight. `plan` is `None` exactly when `supported` is false.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SandboxPreflight {
    pub profile: SandboxProfile,
    pub supported: bool,
    pub reason: String,
    pub plan: Option<SandboxPlan>,
}

impl SandboxPreflight {
    pub fn unsupported(profile: SandboxProfile, reason: impl Into<String>) -> Self {
        Self {
            profile,
            supported: false,
            reason: reason.into(),
            plan: None,
        }
    }
}

/// Sandbox service bound to a configuration and the host capabilities.
#[derive(Debug, Clone)]
pub struct SandboxService {
    config: SandboxConfig,
    capabilities: SandboxCapabilities,
}

impl SandboxService {
    pub fn new(
        config: SandboxConfig,
        capabilities: SandboxCapabilities,
    ) -> Result<Self, SandboxError> {
        config.validate()?;
        Ok(Self {
            config,
            capabilities,
        })
    }

    pub fn detect(config: SandboxConfig) -> Result<Self, SandboxError> {
        Self::new(config, SandboxCapabilities::detect())
    }

    pub fn config(&self) -> &SandboxConfig {
        &self.config
    }

    pub fn capabilities(&self) -> &SandboxCapabilities {
        &self.capabilities
    }

    /// Preflight one operation. A mutating or process operation on an
    /// unsupported profile returns an error and must never execute.
    pub fn preflight(
        &self,
        profile: SandboxProfile,
        side_effect: SideEffectClass,
    ) -> Result<SandboxPlan, SandboxError> {
        let result = self.evaluate(profile, side_effect);
        if !result.supported {
            return Err(SandboxError::Unsupported {
                profile: profile.as_str().to_string(),
                reason: result.reason,
            });
        }
        Ok(result.plan.expect("supported preflight carries a plan"))
    }

    /// Preflight an operation, including whether the executor starts an OS
    /// process (a READ_ONLY tool such as `git status` still needs process
    /// isolation).
    pub fn preflight_operation(
        &self,
        profile: SandboxProfile,
        side_effect: SideEffectClass,
        spawns_process: bool,
    ) -> Result<SandboxPlan, SandboxError> {
        let result = self.evaluate_operation(profile, side_effect, spawns_process);
        if !result.supported {
            return Err(SandboxError::Unsupported {
                profile: profile.as_str().to_string(),
                reason: result.reason,
            });
        }
        Ok(result.plan.expect("supported preflight carries a plan"))
    }

    /// Non-failing variant used to populate policy input. Tools that spawn
    /// processes while classified READ_ONLY must use `evaluate_operation`.
    pub fn evaluate(
        &self,
        profile: SandboxProfile,
        side_effect: SideEffectClass,
    ) -> SandboxPreflight {
        self.evaluate_operation(
            profile,
            side_effect,
            matches!(
                side_effect,
                SideEffectClass::Process
                    | SideEffectClass::Network
                    | SideEffectClass::ExternalSideEffect
            ),
        )
    }

    /// Evaluate an operation with an explicit process-spawn flag.
    pub fn evaluate_operation(
        &self,
        profile: SandboxProfile,
        side_effect: SideEffectClass,
        spawns_process: bool,
    ) -> SandboxPreflight {
        let process_operation = spawns_process
            || matches!(
                side_effect,
                SideEffectClass::Process
                    | SideEffectClass::Network
                    | SideEffectClass::ExternalSideEffect
            );
        match profile {
            SandboxProfile::FullAccess => {
                if !self.config.allow_full_access {
                    return SandboxPreflight::unsupported(
                        profile,
                        "full-access requires explicit allow_full_access configuration",
                    );
                }
                SandboxPreflight {
                    profile,
                    supported: true,
                    reason: "explicit full access".to_string(),
                    plan: Some(SandboxPlan {
                        profile,
                        mechanisms: vec![EnforcementMechanism::ExplicitFullAccess],
                        workspace_write: true,
                        network_allowed: true,
                        os_filesystem_isolation: false,
                    }),
                }
            }
            SandboxProfile::NetworkRestricted => {
                if !self.capabilities.network_isolation {
                    return SandboxPreflight::unsupported(
                        profile,
                        "OS network isolation is unavailable on this host",
                    );
                }
                if process_operation && !self.capabilities.appcontainer {
                    return SandboxPreflight::unsupported(
                        profile,
                        "network-restricted process execution requires AppContainer",
                    );
                }
                let mut mechanisms = vec![EnforcementMechanism::PathAuthority];
                if process_operation {
                    mechanisms.push(EnforcementMechanism::ProcessTreeJobObject);
                    mechanisms.push(EnforcementMechanism::AppContainer);
                }
                SandboxPreflight {
                    profile,
                    supported: true,
                    reason: "network egress confined by OS isolation".to_string(),
                    plan: Some(SandboxPlan {
                        profile,
                        mechanisms,
                        workspace_write: false,
                        network_allowed: false,
                        os_filesystem_isolation: process_operation,
                    }),
                }
            }
            SandboxProfile::ReadOnly | SandboxProfile::WorkspaceWrite => {
                if side_effect == SideEffectClass::Network && !self.capabilities.network_isolation {
                    return SandboxPreflight::unsupported(
                        profile,
                        "network effects require OS network isolation",
                    );
                }
                if process_operation
                    && self.config.require_network_isolation
                    && !self.capabilities.network_isolation
                {
                    return SandboxPreflight::unsupported(
                        profile,
                        "network isolation is required but unavailable on this host",
                    );
                }
                // Fail closed: when isolation is required (the default), a
                // process operation without AppContainer is UNSUPPORTED and
                // never runs with path authority alone.
                if process_operation
                    && self.config.require_process_isolation
                    && !self.capabilities.appcontainer
                {
                    return SandboxPreflight::unsupported(
                        profile,
                        "process isolation is required but AppContainer is unavailable",
                    );
                }
                let mut mechanisms = vec![EnforcementMechanism::PathAuthority];
                if process_operation {
                    mechanisms.push(EnforcementMechanism::ProcessTreeJobObject);
                    if self.capabilities.appcontainer {
                        mechanisms.push(EnforcementMechanism::AppContainer);
                    }
                }
                let appcontainer_enforced =
                    mechanisms.contains(&EnforcementMechanism::AppContainer);
                SandboxPreflight {
                    profile,
                    supported: true,
                    reason: if profile == SandboxProfile::ReadOnly {
                        "read-only workspace scope with path authority".to_string()
                    } else {
                        "workspace writes confined to the canonical scope".to_string()
                    },
                    plan: Some(SandboxPlan {
                        profile,
                        mechanisms,
                        workspace_write: profile.allows_workspace_write(),
                        network_allowed: profile.allows_network(),
                        // Only claim OS filesystem isolation when the OS
                        // mechanism is actually part of the plan.
                        os_filesystem_isolation: process_operation && appcontainer_enforced,
                    }),
                }
            }
        }
    }

    /// Convenience for policy input: is the profile enforceable at all?
    pub fn available_for(&self, profile: SandboxProfile, side_effect: SideEffectClass) -> bool {
        self.evaluate(profile, side_effect).supported
    }

    /// Convenience for policy input when the tool spawns a process.
    pub fn available_for_operation(
        &self,
        profile: SandboxProfile,
        side_effect: SideEffectClass,
        spawns_process: bool,
    ) -> bool {
        self.evaluate_operation(profile, side_effect, spawns_process)
            .supported
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capabilities(appcontainer: bool) -> SandboxCapabilities {
        SandboxCapabilities {
            os: "test".to_string(),
            process_tree_job_object: true,
            appcontainer,
            network_isolation: appcontainer,
            filesystem_isolation: appcontainer,
        }
    }

    #[test]
    fn full_access_is_never_a_fallback() {
        let service = SandboxService::new(SandboxConfig::default(), capabilities(true)).unwrap();
        let mut request = service.evaluate(SandboxProfile::FullAccess, SideEffectClass::Process);
        assert!(!request.supported);
        request = service.evaluate(SandboxProfile::WorkspaceWrite, SideEffectClass::Process);
        assert!(request.supported);
        assert!(!request.plan.unwrap().network_allowed);
    }

    #[test]
    fn network_restricted_fails_closed_without_os_isolation() {
        let service = SandboxService::new(SandboxConfig::default(), capabilities(false)).unwrap();
        assert!(!service.available_for(SandboxProfile::NetworkRestricted, SideEffectClass::Network));
        let service = SandboxService::new(SandboxConfig::default(), capabilities(true)).unwrap();
        assert!(service.available_for(SandboxProfile::NetworkRestricted, SideEffectClass::Network));
    }

    #[test]
    fn required_process_isolation_fails_closed() {
        let config = SandboxConfig {
            require_process_isolation: true,
            ..SandboxConfig::default()
        };
        let service = SandboxService::new(config.clone(), capabilities(false)).unwrap();
        assert!(!service.available_for(SandboxProfile::WorkspaceWrite, SideEffectClass::Process));
        // Read-only file tools do not need process isolation.
        assert!(service.available_for(SandboxProfile::WorkspaceWrite, SideEffectClass::ReadOnly));
        let service = SandboxService::new(config, capabilities(true)).unwrap();
        assert!(service.available_for(SandboxProfile::WorkspaceWrite, SideEffectClass::Process));
    }

    #[test]
    fn explicit_full_access_can_be_enabled() {
        let config = SandboxConfig {
            allow_full_access: true,
            default_profile: "full-access".to_string(),
            ..SandboxConfig::default()
        };
        let service = SandboxService::new(config, capabilities(false)).unwrap();
        assert!(service.available_for(SandboxProfile::FullAccess, SideEffectClass::Process));
    }

    #[test]
    fn default_config_denies_process_without_appcontainer() {
        let service = SandboxService::new(SandboxConfig::default(), capabilities(false)).unwrap();
        assert!(!service.available_for(SandboxProfile::WorkspaceWrite, SideEffectClass::Process));
        assert!(!service.available_for(SandboxProfile::ReadOnly, SideEffectClass::Process));
        // File-only operations still use path authority.
        assert!(service.available_for(
            SandboxProfile::WorkspaceWrite,
            SideEffectClass::WorkspaceMutation
        ));
    }

    #[test]
    fn os_isolation_is_only_claimed_when_appcontainer_is_in_the_plan() {
        let config = SandboxConfig {
            require_process_isolation: false,
            require_network_isolation: false,
            ..SandboxConfig::default()
        };
        let service = SandboxService::new(config, capabilities(false)).unwrap();
        let preflight = service.evaluate(SandboxProfile::WorkspaceWrite, SideEffectClass::Process);
        let plan = preflight.plan.unwrap();
        assert!(!plan.appcontainer_enforced());
        assert!(!plan.os_filesystem_isolation);

        let service = SandboxService::new(SandboxConfig::default(), capabilities(true)).unwrap();
        let preflight = service.evaluate(SandboxProfile::WorkspaceWrite, SideEffectClass::Process);
        let plan = preflight.plan.unwrap();
        assert!(plan.appcontainer_enforced());
        assert!(plan.os_filesystem_isolation);
    }
}
