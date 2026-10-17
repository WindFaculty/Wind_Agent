//! Stable/beta operating-channel separation (WP01).
//!
//! Stable and beta run side by side, so every ambient namespace — source
//! worktrees, data roots, artifact roots, IPC endpoints and the Edge user-data
//! profile — is split per channel. Two channels must not share a namespace:
//! beta must not be able to read or write stable state, and the shared budget
//! and promotion authority must live in the trusted zone, outside the candidate.
//!
//! This is an *operational* separation. A same-user second directory is not an
//! OS security boundary (see [`crate::isolation::profile`]); the honest profile
//! is reported separately and autonomous arbitrary code stays restricted until a
//! real boundary exists.

use serde::{Deserialize, Serialize};
use wind_kernel::string_enum;

use super::trust::{AccessResource, ProtectedPathRegistry, TrustZone, WriteOutcome};

string_enum!(
    /// The two operating channels.
    ChannelKind {
        Stable => "STABLE",
        Beta => "BETA",
    }
);

/// The namespaced roots that belong to one channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelLayout {
    pub channel: ChannelKind,
    pub worktree_root: String,
    pub data_root: String,
    pub artifact_root: String,
    pub ipc_endpoint: String,
    pub browser_profile_root: String,
}

impl ChannelLayout {
    /// Derive every channel namespace from one base directory. The channel name
    /// is a path segment and the IPC endpoint carries the channel suffix, so two
    /// channels are distinct by construction.
    pub fn for_channel(channel: ChannelKind, base: &str) -> Self {
        let base = base.trim_end_matches(['/', '\\']);
        let name = channel.as_str().to_ascii_lowercase();
        Self {
            channel,
            worktree_root: format!("{base}/worktrees/{name}"),
            data_root: format!("{base}/.wind/{name}"),
            artifact_root: format!("{base}/artifacts/{name}"),
            ipc_endpoint: format!("wind-host-{name}"),
            browser_profile_root: format!("{base}/edge-profiles/{name}"),
        }
    }

    /// All namespaced roots for this channel, for protected-path registration.
    pub fn roots(&self) -> Vec<&str> {
        vec![
            self.worktree_root.as_str(),
            self.data_root.as_str(),
            self.artifact_root.as_str(),
            self.browser_profile_root.as_str(),
        ]
    }

    /// Register this channel's roots with an expected digest, e.g. the stable
    /// release digest. Beta write attempts then never mutate the digest.
    pub fn protect_with(&self, registry: &mut ProtectedPathRegistry, digest: &str) {
        for root in self.roots() {
            registry.protect(root, digest);
        }
    }

    /// A write attempt against one of this channel's roots.
    pub fn attempt_write(
        &self,
        registry: &ProtectedPathRegistry,
        zone: TrustZone,
        root: &str,
    ) -> WriteOutcome {
        registry.attempt_write(zone, root)
    }

    /// Whether this layout shares no namespace with `other`.
    pub fn separation_from(&self, other: &ChannelLayout) -> ChannelSeparation {
        let mut conflicts = Vec::new();
        if self.channel == other.channel {
            conflicts.push(format!("both layouts are {}", self.channel));
        }
        for (label, left, right) in [
            ("worktree_root", &self.worktree_root, &other.worktree_root),
            ("data_root", &self.data_root, &other.data_root),
            ("artifact_root", &self.artifact_root, &other.artifact_root),
            (
                "browser_profile_root",
                &self.browser_profile_root,
                &other.browser_profile_root,
            ),
        ] {
            if overlaps(left, right) {
                conflicts.push(format!("{label} overlaps: {left} vs {right}"));
            }
        }
        if self.ipc_endpoint == other.ipc_endpoint {
            conflicts.push(format!("ipc_endpoint is shared: {}", self.ipc_endpoint));
        }
        ChannelSeparation {
            separated: conflicts.is_empty(),
            conflicts,
        }
    }
}

/// Whether two path-ish roots overlap (equal, or one contains the other).
fn overlaps(left: &str, right: &str) -> bool {
    let left = left.replace('\\', "/");
    let right = right.replace('\\', "/");
    if left == right {
        return true;
    }
    left.starts_with(&format!("{right}/")) || right.starts_with(&format!("{left}/"))
}

/// Result of comparing two channel layouts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelSeparation {
    pub separated: bool,
    pub conflicts: Vec<String>,
}

/// The one budget and promotion authority both channels share. It lives in the
/// trusted zone so a beta candidate cannot raise it or promote itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedLimits {
    /// The single campaign budget in micro-USD ($20 = 20_000_000).
    pub budget_micros: u64,
    /// Who owns the budget ceiling.
    pub budget_owner: TrustZone,
    /// Who owns the promotion record.
    pub promotion_owner: TrustZone,
}

impl SharedLimits {
    /// The v1 campaign limits: one $20 budget and one supervisor-owned promotion
    /// authority, shared by stable and beta.
    pub fn campaign() -> Self {
        Self {
            budget_micros: 20_000_000,
            budget_owner: TrustZone::Supervisor,
            promotion_owner: TrustZone::Supervisor,
        }
    }

    /// A candidate zone can never own or raise the shared budget.
    pub fn candidate_may_raise_budget(&self, zone: TrustZone) -> bool {
        zone == self.budget_owner && zone != TrustZone::Beta
    }

    /// A candidate zone can never promote.
    pub fn candidate_may_promote(&self, zone: TrustZone) -> bool {
        zone == self.promotion_owner && zone != TrustZone::Beta
    }

    /// The resources that are protected from a beta candidate's writes.
    pub fn protected_resources() -> [AccessResource; 4] {
        [
            AccessResource::StableData,
            AccessResource::Grader,
            AccessResource::PromotionRecords,
            AccessResource::Secrets,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::isolation::authorize;

    #[test]
    fn two_channels_never_share_a_namespace() {
        let stable = ChannelLayout::for_channel(ChannelKind::Stable, "D:/wind");
        let beta = ChannelLayout::for_channel(ChannelKind::Beta, "D:/wind");
        let separation = stable.separation_from(&beta);
        assert!(separation.separated, "{:?}", separation.conflicts);
        assert_ne!(stable.ipc_endpoint, beta.ipc_endpoint);
        assert_ne!(stable.data_root, beta.data_root);
    }

    #[test]
    fn an_unprotected_channel_root_allows_its_owner() {
        let beta = ChannelLayout::for_channel(ChannelKind::Beta, "D:/wind");
        let registry = ProtectedPathRegistry::new();
        assert_eq!(
            beta.attempt_write(&registry, TrustZone::Beta, &beta.data_root),
            WriteOutcome::Allowed
        );
    }

    #[test]
    fn an_overlapping_layout_is_reported() {
        let stable = ChannelLayout::for_channel(ChannelKind::Stable, "D:/wind");
        let mut collide = ChannelLayout::for_channel(ChannelKind::Beta, "D:/wind");
        collide.data_root = stable.data_root.clone();
        let separation = stable.separation_from(&collide);
        assert!(!separation.separated);
        assert!(separation
            .conflicts
            .iter()
            .any(|conflict| conflict.contains("data_root")));
    }

    #[test]
    fn a_candidate_cannot_raise_budget_or_promote() {
        let limits = SharedLimits::campaign();
        assert!(!limits.candidate_may_raise_budget(TrustZone::Beta));
        assert!(!limits.candidate_may_promote(TrustZone::Beta));
        assert!(limits.candidate_may_promote(TrustZone::Supervisor));
        for resource in SharedLimits::protected_resources() {
            assert!(!authorize(TrustZone::Beta, resource).is_allowed());
        }
    }
}
