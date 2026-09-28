//! Skills view (WA08.P5.T1).
//!
//! Shape of a skills panel that *would* be useful: it lists installed versions
//! and their pins, shows the resolver status (resolved order, missing tools,
//! conflicts) and exposes disable/rollback/revoke. The renderer holds no package
//! bytes, no database handle and no scheduling.
//!
//! # Nothing renders this yet
//!
//! These are inert view structs. As of 2026-09-28 there is no data source for
//! them and no producer:
//!
//! * `ControlPlaneClient` (`apps/desktop/src/plane.rs:15-102`) has sixteen
//!   methods and **none of them is about skills** — no list, no install, no
//!   revoke. There is no wire shape to decode this from.
//! * A repo-wide grep for `SkillsView::`, `InstalledSkillView`,
//!   `ResolverStatusView` and `SkillAction` finds only the re-exports in
//!   `features/mod.rs:19` and `lib.rs:35-36`, plus the tests below. No
//!   production code constructs any of them.
//! * `wind-skills`'s registry and resolver have no production call site (the
//!   one production import is manifest-only, at
//!   `runtime/wind-runtime/src/evolution/skills.rs:15`), so even a
//!   control-plane method would have nothing behind it today.
//!
//! So a reader who sees "skills panel" in a design doc should know: the panel is
//! a typed contract with a renderer-shaped API, and the data is not there yet.
//! [`SkillsView::unavailable`] is the honest state, and it too has no caller.

use serde::{Deserialize, Serialize};

/// One installed skill version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledSkillView {
    pub id: String,
    pub version: String,
    pub status: String,
    pub digest: String,
    /// `true` when this version is pinned by the running task.
    pub pinned: bool,
}

impl InstalledSkillView {
    pub fn can_disable(&self) -> bool {
        self.status == "INSTALLED" || self.status == "BETA"
    }

    pub fn can_rollback(&self) -> bool {
        self.status == "INSTALLED"
    }
}

/// Resolver status for the pinned set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolverStatusView {
    pub resolved: bool,
    pub order: Vec<String>,
    pub missing_tools: Vec<String>,
    pub conflicts: Vec<String>,
    pub digest: Option<String>,
}

impl ResolverStatusView {
    pub fn is_healthy(&self) -> bool {
        self.resolved && self.missing_tools.is_empty() && self.conflicts.is_empty()
    }
}

/// An operator action on one skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillAction {
    Disable { id: String, reason: String },
    Enable { id: String },
    Rollback { id: String, version: String },
    Revoke { id: String, reason: String },
}

impl SkillAction {
    /// Revocation is the only action that overrides a running task's pins.
    pub fn overrides_running_pins(&self) -> bool {
        matches!(self, SkillAction::Revoke { .. })
    }

    pub fn skill_id(&self) -> &str {
        match self {
            SkillAction::Disable { id, .. }
            | SkillAction::Enable { id }
            | SkillAction::Rollback { id, .. }
            | SkillAction::Revoke { id, .. } => id,
        }
    }
}

/// The narrow snapshot the skills panel renders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillsView {
    pub available: bool,
    pub note: String,
    pub installed: Vec<InstalledSkillView>,
    pub resolver: ResolverStatusView,
}

impl SkillsView {
    pub fn unavailable() -> Self {
        Self {
            available: false,
            note: "skills are not exposed by the control API yet".to_string(),
            installed: Vec::new(),
            resolver: ResolverStatusView::default(),
        }
    }

    pub fn from_installed(
        installed: Vec<InstalledSkillView>,
        resolver: ResolverStatusView,
    ) -> Self {
        Self {
            available: true,
            note: String::new(),
            installed,
            resolver,
        }
    }

    pub fn pinned_count(&self) -> usize {
        self.installed.iter().filter(|skill| skill.pinned).count()
    }

    pub fn summary(&self) -> String {
        if !self.available {
            return self.note.clone();
        }
        format!(
            "{} installed ({} pinned); resolver {}",
            self.installed.len(),
            self.pinned_count(),
            if self.resolver.is_healthy() {
                "healthy"
            } else {
                "blocked"
            }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed(id: &str, status: &str, pinned: bool) -> InstalledSkillView {
        InstalledSkillView {
            id: id.to_string(),
            version: "1.0.0".to_string(),
            status: status.to_string(),
            digest: "d".to_string(),
            pinned,
        }
    }

    #[test]
    fn unavailable_is_explicit() {
        let view = SkillsView::unavailable();
        assert!(!view.available);
        assert_eq!(view.pinned_count(), 0);
        assert!(!view.summary().is_empty());
    }

    #[test]
    fn resolver_status_surfaces_conflicts() {
        let resolver = ResolverStatusView {
            resolved: false,
            missing_tools: vec!["editor.mutate".to_string()],
            conflicts: vec!["repo-tour".to_string()],
            ..ResolverStatusView::default()
        };
        assert!(!resolver.is_healthy());
        let view =
            SkillsView::from_installed(vec![installed("repo-tour", "INSTALLED", true)], resolver);
        assert_eq!(view.pinned_count(), 1);
        assert!(view.summary().contains("blocked"));
    }

    #[test]
    fn only_revoke_overrides_running_pins() {
        assert!(SkillAction::Revoke {
            id: "a".to_string(),
            reason: "cve".to_string()
        }
        .overrides_running_pins());
        assert!(!SkillAction::Disable {
            id: "a".to_string(),
            reason: "unused".to_string()
        }
        .overrides_running_pins());
        assert!(!SkillAction::Rollback {
            id: "a".to_string(),
            version: "0.9.0".to_string()
        }
        .overrides_running_pins());
    }

    #[test]
    fn disable_and_rollback_affordances_follow_status() {
        let beta = installed("a", "BETA", true);
        assert!(beta.can_disable());
        assert!(!beta.can_rollback());
        let stable = installed("a", "INSTALLED", true);
        assert!(stable.can_disable());
        assert!(stable.can_rollback());
    }
}
