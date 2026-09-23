//! Artifact retention referenced by bundles, lessons and candidates
//! (WA08.P1.T3).
//!
//! An artifact may be reclaimed only when no live bundle, lesson or skill
//! candidate still references it. The ledger is the single source of that
//! decision; deletion is a composition-root concern (storage), not a memory
//! concern.

use std::collections::{BTreeMap, BTreeSet};

/// Why an artifact is still pinned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HolderKind {
    Bundle,
    Lesson,
    Candidate,
}

/// One retention hold: a holder id keeps an artifact alive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetentionHold {
    pub artifact_id: String,
    pub holder_id: String,
    pub holder: HolderKind,
}

/// Reference-counting ledger for artifact retention.
#[derive(Debug, Clone, Default)]
pub struct ArtifactRetention {
    holds: BTreeMap<String, BTreeSet<(HolderKind, String)>>,
}

impl ArtifactRetention {
    pub fn new() -> Self {
        Self::default()
    }

    /// Pin `artifact_id` for `holder_id`.
    pub fn hold(
        &mut self,
        artifact_id: impl Into<String>,
        holder_id: impl Into<String>,
        holder: HolderKind,
    ) {
        self.holds
            .entry(artifact_id.into())
            .or_default()
            .insert((holder, holder_id.into()));
    }

    /// Release one holder. The artifact is reclaimable only when its last
    /// holder is gone.
    pub fn release(&mut self, artifact_id: &str, holder_id: &str, holder: HolderKind) -> bool {
        let Some(holders) = self.holds.get_mut(artifact_id) else {
            return false;
        };
        let removed = holders.remove(&(holder, holder_id.to_string()));
        if holders.is_empty() {
            self.holds.remove(artifact_id);
        }
        removed
    }

    /// Drop every hold belonging to one revoked holder (e.g. a revoked lesson).
    pub fn release_holder(&mut self, holder_id: &str) {
        for holders in self.holds.values_mut() {
            holders.retain(|(_, id)| id != holder_id);
        }
        self.holds.retain(|_, holders| !holders.is_empty());
    }

    pub fn is_retained(&self, artifact_id: &str) -> bool {
        self.holds.contains_key(artifact_id)
    }

    /// Artifacts nobody references any more; safe for the caller to reclaim.
    pub fn reclaimable(&self, artifact_ids: &[String]) -> Vec<String> {
        artifact_ids
            .iter()
            .filter(|artifact| !self.is_retained(artifact))
            .cloned()
            .collect()
    }

    pub fn holders(&self, artifact_id: &str) -> Vec<RetentionHold> {
        self.holds
            .get(artifact_id)
            .into_iter()
            .flatten()
            .map(|(holder, holder_id)| RetentionHold {
                artifact_id: artifact_id.to_string(),
                holder_id: holder_id.clone(),
                holder: *holder,
            })
            .collect()
    }

    pub fn len(&self) -> usize {
        self.holds.len()
    }

    pub fn is_empty(&self) -> bool {
        self.holds.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bundle_hold_keeps_the_artifact_alive() {
        let mut ledger = ArtifactRetention::new();
        ledger.hold("art_1", "run_1", HolderKind::Bundle);
        assert!(ledger.is_retained("art_1"));
        assert!(ledger.reclaimable(&["art_1".to_string()]).is_empty());

        assert!(!ledger.release("art_1", "run_1", HolderKind::Lesson));
        assert!(ledger.release("art_1", "run_1", HolderKind::Bundle));
        assert!(!ledger.is_retained("art_1"));
        assert_eq!(
            ledger.reclaimable(&["art_1".to_string()]),
            vec!["art_1".to_string()]
        );
    }

    #[test]
    fn a_revoked_holder_releases_only_its_own_refs() {
        let mut ledger = ArtifactRetention::new();
        ledger.hold("art_1", "lesson_a", HolderKind::Lesson);
        ledger.hold("art_1", "run_1", HolderKind::Bundle);
        ledger.hold("art_2", "lesson_a", HolderKind::Lesson);
        ledger.release_holder("lesson_a");
        assert!(ledger.is_retained("art_1"));
        assert!(!ledger.is_retained("art_2"));
        assert_eq!(ledger.holders("art_1").len(), 1);
    }
}
