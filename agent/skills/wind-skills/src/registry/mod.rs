//! Skill registry: install/disable/rollback with atomic events
//! (WA08.P3.T3).
//!
//! The registry owns the installation state *for the lifetime of the process*.
//! Every mutation appends an event in the same call, so a crash cannot leave a
//! version installed without its event — but the state is RAM, not a table: no
//! `migrations/sqlite/*.sql` creates a skill table, so everything is lost when
//! the process exits.
//!
//! The intended contract for a pinned set is: a running task keeps its pinned
//! resolved set, and only an emergency [`SkillRegistry::revoke`] overrides the
//! pins, otherwise the task must checkpoint and start a new attempt. **No task
//! holds a pin set today** — [`SkillRegistry::effective_pins`] has no caller
//! outside tests. Treat it as the rule a future caller must uphold, not a
//! running guarantee. See the "Wiring status" section in `lib.rs`.
//!
//! Two transitions are deliberately *not* symmetric, because a symmetric pair
//! is a way around a safety gate:
//!
//! * [`SkillRegistry::revoke`] outranks everything. Neither
//!   [`SkillRegistry::rollback`], [`SkillRegistry::enable`] nor
//!   [`SkillRegistry::install`] can undo it — only an operator can.
//! * [`SkillRegistry::disable`] then [`SkillRegistry::enable`] returns a
//!   package to the status it held before, so the round trip is not a route
//!   from beta staging to a stable install.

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
    /// The status this record held before it was disabled. `enable` restores
    /// it, so a staged beta returns to beta instead of being promoted to a
    /// stable install. `None` means "was not disabled" — or that the record
    /// predates this field, in which case `enable` refuses rather than guess.
    #[serde(default)]
    pub previous_status: Option<InstallationStatus>,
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
    ///
    /// Fail-closed on permissions: a manifest that declares any permission is
    /// rejected, because this entry point carries no evidence that the grant
    /// exists. Use [`SkillRegistry::install_granted`] for such a package.
    pub fn install(
        &mut self,
        manifest: &SkillManifest,
        at_ms: u64,
    ) -> Result<&SkillInstallation, SkillError> {
        self.install_granted(manifest, &[], at_ms)
    }

    /// Install a package whose every declared permission the caller lists in
    /// `granted`. A permission outside that set aborts the install: a skill
    /// never widens an effective grant by being written down.
    ///
    /// `granted` is the caller's *attestation*, not a verified grant. This
    /// registry holds no grant store, so it cannot confirm the grant exists —
    /// a caller that passes `&manifest.permissions` passes the check. What the
    /// check buys is that the registry never silently records a permission as
    /// installable on its own authority: someone has to say out loud which
    /// grants they are relying on, and that list is what a reviewer audits.
    /// The authority that actually issues a grant lives outside this crate, so
    /// do not read a successful `install_granted` as "the grant was verified".
    pub fn install_granted(
        &mut self,
        manifest: &SkillManifest,
        granted: &[&str],
        at_ms: u64,
    ) -> Result<&SkillInstallation, SkillError> {
        self.install_with(
            manifest,
            InstallationStatus::Installed,
            granted,
            at_ms,
            "installed",
        )
    }

    /// Stage a generated package for beta; it is not a stable install.
    ///
    /// Staging deliberately does not consult a grant set: beta is the stage a
    /// package occupies *before* its permissions are granted.
    pub fn stage_beta(
        &mut self,
        manifest: &SkillManifest,
        at_ms: u64,
    ) -> Result<&SkillInstallation, SkillError> {
        self.install_with(
            manifest,
            InstallationStatus::Beta,
            &[],
            at_ms,
            "staged beta",
        )
    }

    fn install_with(
        &mut self,
        manifest: &SkillManifest,
        status: InstallationStatus,
        granted: &[&str],
        at_ms: u64,
        detail: &str,
    ) -> Result<&SkillInstallation, SkillError> {
        manifest.validate()?;
        // A stable install must not carry a permission the caller cannot show
        // a grant for. Beta is exempt: it is not a stable install.
        if status == InstallationStatus::Installed {
            let ungranted: Vec<String> = manifest
                .permissions
                .iter()
                .filter(|permission| !granted.contains(&permission.as_str()))
                .cloned()
                .collect();
            if !ungranted.is_empty() {
                return Err(SkillError::PermissionNotGranted {
                    skill: manifest.id.clone(),
                    permissions: ungranted,
                });
            }
        }
        if let Some(existing) = self.current.get(&manifest.id) {
            if existing.status == InstallationStatus::Revoked {
                return Err(SkillError::IllegalState {
                    skill: manifest.id.clone(),
                    detail: "a revoked skill must be re-enabled by an operator".to_string(),
                });
            }
            // A disable is an operator decision, so installing over one would
            // undo it without anyone deciding to. It would also promote the
            // record to whatever status this call carries, which is exactly
            // the promotion the `disable` -> `enable` round trip exists to
            // prevent: `enable` restores the *previous* status, and install
            // never reads it. Refuse before touching history, so a refused
            // install leaves the registry and its event log untouched.
            if existing.status == InstallationStatus::Disabled {
                return Err(SkillError::IllegalState {
                    skill: manifest.id.clone(),
                    detail: "this skill is disabled; enable it to restore the status it \
                             held before, or reinstall it deliberately"
                        .to_string(),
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
            previous_status: None,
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
    ///
    /// The status being left behind is recorded so [`SkillRegistry::enable`]
    /// can return the package to where it was rather than to `Installed`.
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
            if installation.status != InstallationStatus::Disabled {
                installation.previous_status = Some(installation.status);
            }
            installation.status = InstallationStatus::Disabled;
            installation.reason = Some(reason.clone());
            installation.version.clone()
        };
        self.record(RegistryEventKind::Disabled, id, &version, at_ms, &reason);
        Ok(())
    }

    /// Re-enable a disabled skill, restoring the status it held before it was
    /// disabled. A staged beta returns to `Beta`; it is never promoted to a
    /// stable install by the round trip.
    pub fn enable(&mut self, id: &str, at_ms: u64) -> Result<(), SkillError> {
        let version =
            {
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
                // Fail-closed: `None` means this record never recorded what it was
                // before it was disabled — a store written before the field existed.
                // Guessing `Installed` here would promote an unknown record to a
                // stable install, which is the one promotion this round trip exists
                // to prevent. Unknown stays unknown; an operator reinstalls.
                let previous = installation.previous_status.take().ok_or_else(|| {
                    SkillError::IllegalState {
                        skill: id.to_string(),
                        detail: "this record has no previous_status, so the status it \
                             held before it was disabled is unknown; it cannot be \
                             enabled by guessing. Reinstall the package."
                            .to_string(),
                    }
                })?;
                installation.status = previous;
                installation.reason = None;
                installation.version.clone()
            };
        self.record(RegistryEventKind::Enabled, id, &version, at_ms, "enabled");
        Ok(())
    }

    /// Roll back to a previously installed version.
    ///
    /// The restored record keeps the status that version held when it was
    /// installed, so rolling back cannot promote a staged beta to stable.
    /// A revoked skill has no rollback: the emergency revoke outranks every
    /// other transition and only an operator can clear it.
    pub fn rollback(
        &mut self,
        id: &str,
        target_version: &str,
        at_ms: u64,
    ) -> Result<&SkillInstallation, SkillError> {
        // Fail closed *before* touching history, so a refused rollback leaves
        // the registry and its event log exactly as they were.
        let current = self
            .current
            .get(id)
            .cloned()
            .ok_or_else(|| SkillError::NotFound(id.to_string()))?;
        if current.status == InstallationStatus::Revoked {
            return Err(SkillError::IllegalState {
                skill: id.to_string(),
                detail: "a revoked skill cannot be rolled back; an operator must re-enable it"
                    .to_string(),
            });
        }
        let target = self
            .history
            .iter()
            .find(|entry| entry.id == id && entry.version == target_version)
            .cloned()
            .ok_or_else(|| SkillError::NotFound(format!("{id}@{target_version}")))?;
        // A disabled target would be restored as a record that nothing can
        // move again: `enable` refuses a record with no `previous_status`
        // rather than guess one, and `install` will not walk past a disable.
        // Refusing here keeps rollback from manufacturing that dead end.
        if target.status == InstallationStatus::Disabled {
            return Err(SkillError::IllegalState {
                skill: id.to_string(),
                detail: "that version was recorded while disabled, so restoring it would \
                         leave a record no transition can move; install it deliberately \
                         instead"
                    .to_string(),
            });
        }
        self.history
            .retain(|entry| !(entry.id == id && entry.version == target_version));
        self.history.push(current);
        let restored = SkillInstallation {
            status: target.status,
            reason: None,
            previous_status: None,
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

    /// Emergency revoke, and terminal: no other transition undoes it. A running
    /// task's pins would be overridden immediately — no task holds pins today
    /// (see the wiring status in `lib.rs`).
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
            installation.previous_status = None;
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
mod tests;
