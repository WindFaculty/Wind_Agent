//! Sandbox preflight: turn a profile into an enforceable plan or fail closed.

use crate::sandbox::capability::SandboxCapabilities;
use crate::sandbox::error::SandboxError;
use crate::sandbox::isolation::{
    AppContainerBackend, IsolationBackend, IsolationError, IsolationRequest, IsolationRouter,
};
use crate::sandbox::profile::{SandboxConfig, SandboxProfile};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use wind_tooling::domain::SideEffectClass;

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
    isolation: IsolationRouter,
}

impl SandboxService {
    pub fn new(
        config: SandboxConfig,
        capabilities: SandboxCapabilities,
    ) -> Result<Self, SandboxError> {
        config.validate()?;
        let isolation = IsolationRouter::new(vec![Arc::new(AppContainerBackend {
            available: capabilities.appcontainer,
            process_tree_job_object: capabilities.process_tree_job_object,
        })]);
        Ok(Self {
            config,
            capabilities,
            isolation,
        })
    }

    /// Replace the ordered OS isolation candidates at the composition root.
    /// The first compatible, available backend is selected.
    pub fn with_isolation_backends(mut self, backends: Vec<Arc<dyn IsolationBackend>>) -> Self {
        self.isolation = IsolationRouter::new(backends);
        self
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
                if !process_operation && !self.capabilities.network_isolation {
                    return SandboxPreflight::unsupported(
                        profile,
                        "OS network isolation is unavailable on this host",
                    );
                }
                let selected = if process_operation {
                    match self.isolation.select(IsolationRequest {
                        process_isolation: true,
                        filesystem_isolation: true,
                        network_isolation: true,
                        ..IsolationRequest::default()
                    }) {
                        Ok(mechanism) => Some(mechanism),
                        Err(error) => {
                            return SandboxPreflight::unsupported(
                                profile,
                                format!("isolation selection failed: {error:?}"),
                            )
                        }
                    }
                } else {
                    None
                };
                let mut mechanisms = vec![EnforcementMechanism::PathAuthority];
                if process_operation {
                    mechanisms.push(EnforcementMechanism::ProcessTreeJobObject);
                    mechanisms.push(selected.expect("checked isolation selection"));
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
                if !process_operation
                    && side_effect == SideEffectClass::Network
                    && !self.capabilities.network_isolation
                {
                    return SandboxPreflight::unsupported(
                        profile,
                        "network effects require OS network isolation",
                    );
                }
                // Fail closed when the requested OS isolation is unavailable.
                let selected = if process_operation {
                    match self.isolation.select(IsolationRequest {
                        process_isolation: self.config.require_process_isolation,
                        filesystem_isolation: self.config.require_process_isolation,
                        network_isolation: self.config.require_network_isolation,
                        ..IsolationRequest::default()
                    }) {
                        Ok(mechanism) => Some(mechanism),
                        Err(IsolationError::PolicyDenied) => {
                            return SandboxPreflight::unsupported(
                                profile,
                                "isolation backend denied the operation by policy",
                            );
                        }
                        Err(_) => None,
                    }
                } else {
                    None
                };
                if process_operation
                    && (self.config.require_process_isolation
                        || self.config.require_network_isolation)
                    && selected.is_none()
                {
                    return SandboxPreflight::unsupported(
                        profile,
                        "required isolation is unavailable: no compatible backend",
                    );
                }
                let mut mechanisms = vec![EnforcementMechanism::PathAuthority];
                if process_operation {
                    mechanisms.push(EnforcementMechanism::ProcessTreeJobObject);
                    if self.capabilities.appcontainer && self.config.require_process_isolation {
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
