//! Skill registry: install/disable/rollback with atomic events
//! (WA08.P3.T3).
//!
//! The registry owns the durable installation state. Every mutation appends an
//! event in the same call, so a crash cannot leave a version installed without
//! its event. A running task keeps its pinned resolved set: only an emergency
//! [`SkillRegistry::revoke`] overrides the pins, otherwise the task must
//! checkpoint and start a new attempt.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::SkillError;
use crate::manifest::{parse_version, SkillManifest};
use crate::resolver::SkillPin;

wind_kernel::string_enum!(
    /// Installation lifecycle status.
    InstallationStatus {
        Installed => "INSTALLED",
        Beta => "BETA",
        Disabled => "DISABLED",
        Revoked => "REVOKED",
    }
);

wind_kernel::string_enum!(
    /// What happened to the registry.
    RegistryEventKind {
        Installed => "INSTALLED",
        Disabled => "DISABLED",
        Enabled => "ENABLED",
        RolledBack => "ROLLED_BACK",
        Revoked => "REVOKED",
    }
);

/// One installed skill version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillInstallation {
    pub id: String,
    pub version: String,
    pub digest: String,
    pub status: InstallationStatus,
    pub installed_at_ms: u64,
    #[serde(default)]
    pub reason: Option<String>,
}

/// An append-only registry event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryEvent {
    pub sequence: u64,
    pub kind: RegistryEventKind,
    pub skill_id: String,
    pub version: String,
    pub at_ms: u64,
    #[serde(default)]
    pub detail: String,
}

/// The pins a running task currently sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectivePins {
    pub active: Vec<SkillPin>,
    pub revoked: Vec<String>,
}

/// The install registry.
#[derive(Debug, Clone, Default)]
pub struct SkillRegistry {
    current: BTreeMap<String, SkillInstallation>,
    history: Vec<SkillInstallation>,
    events: Vec<RegistryEvent>,
    sequence: u64,
}

impl SkillRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, id: &str) -> Option<&SkillInstallation> {
        self.current.get(id)
    }

    pub fn is_revoked(&self, id: &str) -> bool {
        self.current
            .get(id)
            .is_some_and(|installation| installation.status == InstallationStatus::Revoked)
    }

    pub fn events(&self) -> &[RegistryEvent] {
        &self.events
    }

    pub fn history(&self) -> &[SkillInstallation] {
        &self.history
    }

    pub fn len(&self) -> usize {
        self.current.len()
    }

    pub fn is_empty(&self) -> bool {
        self.current.is_empty()
    }

    /// Install (or upgrade) a validated skill. A downgrade must go through
    /// [`SkillRegistry::rollback`].
    pub fn install(
        &mut self,
        manifest: &SkillManifest,
        at_ms: u64,
    ) -> Result<&SkillInstallation, SkillError> {
        self.install_with(manifest, InstallationStatus::Installed, at_ms, "installed")
    }

    /// Stage a generated package for beta; it is not a stable install.
    pub fn stage_beta(
        &mut self,
        manifest: &SkillManifest,
        at_ms: u64,
    ) -> Result<&SkillInstallation, SkillError> {
        self.install_with(manifest, InstallationStatus::Beta, at_ms, "staged beta")
    }

    fn install_with(
        &mut self,
        manifest: &SkillManifest,
        status: InstallationStatus,
        at_ms: u64,
        detail: &str,
    ) -> Result<&SkillInstallation, SkillError> {
        manifest.validate()?;
        if let Some(existing) = self.current.get(&manifest.id) {
            if existing.status == InstallationStatus::Revoked {
                return Err(SkillError::IllegalState {
                    skill: manifest.id.clone(),
                    detail: "a revoked skill must be re-enabled by an operator".to_string(),
                });
            }
            if let (Some(old), Some(new)) = (
                parse_version(&existing.version),
                parse_version(&manifest.version),
            ) {
                if new < old {
                    return Err(SkillError::IllegalState {
                        skill: manifest.id.clone(),
                        detail: "downgrade must use rollback".to_string(),
                    });
                }
            }
            self.history.push(existing.clone());
        }
        let installation = SkillInstallation {
            id: manifest.id.clone(),
            version: manifest.version.clone(),
            digest: crate::resolver::digest(manifest),
            status,
            installed_at_ms: at_ms,
            reason: None,
        };
        self.current.insert(manifest.id.clone(), installation);
        self.record(
            RegistryEventKind::Installed,
            &manifest.id,
            &manifest.version,
            at_ms,
            detail,
        );
        Ok(self.current.get(&manifest.id).expect("just inserted"))
    }

    /// Disable an installed skill; it stays on disk but is not resolved.
    pub fn disable(
        &mut self,
        id: &str,
        at_ms: u64,
        reason: impl Into<String>,
    ) -> Result<(), SkillError> {
        let reason = reason.into();
        let version = {
            let installation = self
                .current
                .get_mut(id)
                .ok_or_else(|| SkillError::NotFound(id.to_string()))?;
            if installation.status == InstallationStatus::Revoked {
                return Err(SkillError::IllegalState {
                    skill: id.to_string(),
                    detail: "a revoked skill cannot be disabled".to_string(),
                });
            }
            installation.status = InstallationStatus::Disabled;
            installation.reason = Some(reason.clone());
            installation.version.clone()
        };
        self.record(RegistryEventKind::Disabled, id, &version, at_ms, &reason);
        Ok(())
    }

    /// Re-enable a disabled skill.
    pub fn enable(&mut self, id: &str, at_ms: u64) -> Result<(), SkillError> {
        let version = {
            let installation = self
                .current
                .get_mut(id)
                .ok_or_else(|| SkillError::NotFound(id.to_string()))?;
            if installation.status != InstallationStatus::Disabled {
                return Err(SkillError::IllegalState {
                    skill: id.to_string(),
                    detail: "only a disabled skill can be enabled".to_string(),
                });
            }
            installation.status = InstallationStatus::Installed;
            installation.reason = None;
            installation.version.clone()
        };
        self.record(RegistryEventKind::Enabled, id, &version, at_ms, "enabled");
        Ok(())
    }

    /// Roll back to a previously installed version.
    pub fn rollback(
        &mut self,
        id: &str,
        target_version: &str,
        at_ms: u64,
    ) -> Result<&SkillInstallation, SkillError> {
        let target = self
            .history
            .iter()
            .find(|entry| entry.id == id && entry.version == target_version)
            .cloned()
            .ok_or_else(|| SkillError::NotFound(format!("{id}@{target_version}")))?;
        let current = self
            .current
            .get(id)
            .cloned()
            .ok_or_else(|| SkillError::NotFound(id.to_string()))?;
        self.history
            .retain(|entry| !(entry.id == id && entry.version == target_version));
        self.history.push(current);
        let restored = SkillInstallation {
            status: InstallationStatus::Installed,
            reason: None,
            ..target
        };
        self.current.insert(id.to_string(), restored);
        self.record(
            RegistryEventKind::RolledBack,
            id,
            target_version,
            at_ms,
            "rolled back",
        );
        Ok(self.current.get(id).expect("just inserted"))
    }

    /// Emergency revoke. A running task's pins are overridden immediately.
    pub fn revoke(
        &mut self,
        id: &str,
        at_ms: u64,
        reason: impl Into<String>,
    ) -> Result<(), SkillError> {
        let reason = reason.into();
        let version = {
            let installation = self
                .current
                .get_mut(id)
                .ok_or_else(|| SkillError::NotFound(id.to_string()))?;
            installation.status = InstallationStatus::Revoked;
            installation.reason = Some(reason.clone());
            installation.version.clone()
        };
        self.record(RegistryEventKind::Revoked, id, &version, at_ms, &reason);
        Ok(())
    }

    /// Compute the pins still effective for a running task.
    pub fn effective_pins(&self, pins: &[SkillPin]) -> EffectivePins {
        let mut active = Vec::new();
        let mut revoked = Vec::new();
        for pin in pins {
            if self.is_revoked(&pin.id) {
                revoked.push(pin.id.clone());
            } else {
                active.push(pin.clone());
            }
        }
        EffectivePins { active, revoked }
    }

    fn record(
        &mut self,
        kind: RegistryEventKind,
        skill_id: &str,
        version: &str,
        at_ms: u64,
        detail: &str,
    ) {
        self.sequence += 1;
        self.events.push(RegistryEvent {
            sequence: self.sequence,
            kind,
            skill_id: skill_id.to_string(),
            version: version.to_string(),
            at_ms,
            detail: detail.to_string(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::tests::base_manifest;

    fn install(registry: &mut SkillRegistry, version: &str, at_ms: u64) {
        let mut manifest = base_manifest("demo");
        manifest.version = version.to_string();
        registry.install(&manifest, at_ms).unwrap();
    }

    #[test]
    fn install_then_disable_records_events() {
        let mut registry = SkillRegistry::new();
        install(&mut registry, "1.0.0", 1);
        assert_eq!(
            registry.get("demo").unwrap().status,
            InstallationStatus::Installed
        );
        registry.disable("demo", 2, "operator").unwrap();
        assert_eq!(
            registry.get("demo").unwrap().status,
            InstallationStatus::Disabled
        );
        assert_eq!(registry.events().len(), 2);
        assert_eq!(registry.events()[1].kind, RegistryEventKind::Disabled);
    }

    #[test]
    fn a_downgrade_requires_rollback() {
        let mut registry = SkillRegistry::new();
        install(&mut registry, "1.0.0", 1);
        install(&mut registry, "2.0.0", 2);
        let mut old = base_manifest("demo");
        old.version = "1.0.0".to_string();
        assert!(matches!(
            registry.install(&old, 3),
            Err(SkillError::IllegalState { .. })
        ));
        registry.rollback("demo", "1.0.0", 4).unwrap();
        assert_eq!(registry.get("demo").unwrap().version, "1.0.0");
        assert_eq!(
            registry.events().last().unwrap().kind,
            RegistryEventKind::RolledBack
        );
    }

    #[test]
    fn revoke_overrides_a_running_tasks_pins() {
        let mut registry = SkillRegistry::new();
        install(&mut registry, "1.0.0", 1);
        let pin = SkillPin {
            id: "demo".to_string(),
            version: "1.0.0".to_string(),
            digest: "d".to_string(),
        };
        let effective = registry.effective_pins(std::slice::from_ref(&pin));
        assert_eq!(effective.active, vec![pin.clone()]);
        assert!(effective.revoked.is_empty());

        registry.revoke("demo", 2, "emergency").unwrap();
        let effective = registry.effective_pins(std::slice::from_ref(&pin));
        assert!(effective.active.is_empty());
        assert_eq!(effective.revoked, vec!["demo".to_string()]);
    }

    #[test]
    fn beta_staging_is_not_a_stable_install() {
        let mut registry = SkillRegistry::new();
        let manifest = base_manifest("demo");
        registry.stage_beta(&manifest, 1).unwrap();
        assert_eq!(
            registry.get("demo").unwrap().status,
            InstallationStatus::Beta
        );
    }
}
