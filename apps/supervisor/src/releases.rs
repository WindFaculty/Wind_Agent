//! Release records and the single stable/beta selection (WA09.P4/P5).
//!
//! The supervisor is the only writer of the release selection. A release is
//! built from a candidate whose lifecycle already reached `BetaActive` or
//! `UserAccepted`; the candidate digest travels with the release so promotion
//! can prove the thing a user accepted is the thing being activated.

use serde::{Deserialize, Serialize};
use wind_evolution::candidates::{CandidateBundle, CandidateState};
use wind_kernel::string_enum;

use crate::SupervisorError;

string_enum!(
    /// The two release channels the supervisor owns.
    ReleaseChannel {
        Stable => "STABLE",
        Beta => "BETA",
    }
);

/// An immutable release descriptor. `candidate_digest` is the identity a user
/// accepted; `artifact_digest` is the bytes that will actually run. They must
/// correspond to the same build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseManifest {
    pub release_id: String,
    pub candidate_id: String,
    pub candidate_digest: String,
    pub artifact_digest: String,
    pub parent_release_digest: Option<String>,
    pub schema_version: u64,
    pub rollback_compatible: bool,
}

impl ReleaseManifest {
    /// Build a release from a candidate that is eligible for beta/stable. The
    /// candidate must be `BetaActive` or `UserAccepted` and the artifact digest
    /// must equal the one the candidate recorded at build time.
    pub fn from_candidate(
        release_id: impl Into<String>,
        bundle: &CandidateBundle,
        parent_release_digest: Option<String>,
        schema_version: u64,
    ) -> Result<Self, SupervisorError> {
        if !matches!(
            bundle.state,
            CandidateState::BetaActive | CandidateState::UserAccepted
        ) {
            return Err(SupervisorError::Release {
                reason: format!(
                    "candidate {} is {} and cannot become a release",
                    bundle.manifest.candidate_id,
                    bundle.state.as_str()
                ),
            });
        }
        let artifact_digest =
            bundle
                .artifact_digest
                .clone()
                .ok_or_else(|| SupervisorError::Release {
                    reason: "candidate has no built artifact digest".to_string(),
                })?;
        Ok(Self {
            release_id: release_id.into(),
            candidate_id: bundle.manifest.candidate_id.clone(),
            candidate_digest: bundle.digest.clone(),
            artifact_digest,
            parent_release_digest,
            schema_version,
            rollback_compatible: bundle.manifest.rollback_compatible,
        })
    }
}

/// Stable/beta selection plus the last-good stable release used for rollback.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReleaseRegistry {
    pub stable: Option<ReleaseManifest>,
    pub beta: Option<ReleaseManifest>,
    pub last_good: Option<ReleaseManifest>,
}

impl ReleaseRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record the current stable release as last-good without changing it.
    pub fn remember_last_good(&mut self) {
        if let Some(stable) = &self.stable {
            self.last_good = Some(stable.clone());
        }
    }

    pub fn select_beta(&mut self, manifest: ReleaseManifest) {
        self.beta = Some(manifest);
    }

    /// Atomically select a new stable release; the previous stable becomes
    /// last-good in the same step, so no mixed-release state is observable.
    pub fn select_stable(&mut self, manifest: ReleaseManifest) {
        self.last_good = self.stable.take();
        self.stable = Some(manifest);
    }

    /// Restore the last-good stable release; returns `false` when there is none.
    pub fn restore_last_good(&mut self) -> bool {
        match self.last_good.clone() {
            Some(manifest) => {
                self.stable = Some(manifest);
                true
            }
            None => false,
        }
    }

    pub fn stable_digest(&self) -> Option<&str> {
        self.stable
            .as_ref()
            .map(|manifest| manifest.candidate_digest.as_str())
    }

    pub fn stable_schema(&self) -> Option<u64> {
        self.stable.as_ref().map(|manifest| manifest.schema_version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_evolution::candidates::{BuildOutcome, CandidateManifest, ContractReport};

    fn active_bundle() -> CandidateBundle {
        let manifest = CandidateManifest {
            schema_version: 1,
            candidate_id: "c1".to_string(),
            parent_revision: "rev".to_string(),
            patch_hash: "sha256:patch".to_string(),
            base_release_digest: "sha256:base".to_string(),
            runtime_hash: "sha256:runtime".to_string(),
            router_hash: "sha256:router".to_string(),
            integration_hashes: Default::default(),
            skill_pins: vec![],
            config_digest: "sha256:config".to_string(),
            memory_snapshot_policy: "isolated".to_string(),
            evidence: vec![],
            rollback_compatible: true,
            created_by: "agent".to_string(),
        };
        let mut bundle = CandidateBundle::draft(manifest, 0).unwrap();
        bundle
            .record_build(
                &BuildOutcome {
                    artifact_digest: "sha256:artifact".to_string(),
                    build_logs_digest: "sha256:logs".to_string(),
                    toolchain_lock: "1.97".to_string(),
                    dependency_lock_digest: "sha256:lock".to_string(),
                    isolated_environment: true,
                    deadline_met: true,
                },
                1,
            )
            .unwrap();
        bundle
            .pass_contract(
                &ContractReport {
                    contract_tests_passed: true,
                    security_tests_passed: true,
                    failed: vec![],
                },
                2,
            )
            .unwrap();
        bundle.start_evaluation(3).unwrap();
        bundle
            .mark_beta_ready(
                &wind_evolution::candidates::EvaluationPass {
                    candidate_digest: bundle.digest.clone(),
                    hard_gates_passed: true,
                    evidence_matches_artifact: true,
                    holdout_leaked: false,
                },
                4,
            )
            .unwrap();
        bundle.activate_beta(5).unwrap();
        bundle
    }

    #[test]
    fn selecting_stable_never_observes_a_mixed_release() {
        let mut registry = ReleaseRegistry::new();
        let first = ReleaseManifest {
            release_id: "r0".to_string(),
            candidate_id: "c0".to_string(),
            candidate_digest: "sha256:c0".to_string(),
            artifact_digest: "sha256:a0".to_string(),
            parent_release_digest: None,
            schema_version: 1,
            rollback_compatible: true,
        };
        registry.select_stable(first.clone());
        let second =
            ReleaseManifest::from_candidate("r1", &active_bundle(), Some("sha256:c0".into()), 2)
                .unwrap();
        registry.select_stable(second);
        assert_eq!(registry.last_good.as_ref().unwrap().release_id, "r0");
        assert!(registry.restore_last_good());
        assert_eq!(registry.stable.as_ref().unwrap().release_id, "r0");
    }
}
