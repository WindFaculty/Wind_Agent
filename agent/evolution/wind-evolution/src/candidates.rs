//! Candidate bundles: an immutable, digest-addressed unit of self-modification
//! (WA09.P2).
//!
//! A candidate is built in an isolated environment, passes contract and
//! security tests, is evaluated against a baseline and only then becomes
//! eligible for beta activation. The bundle digest is the SHA-256 of its
//! manifest content: rebuilding or changing one bound hash produces a new
//! candidate and invalidates all prior evidence. A candidate never writes the
//! stable release, the grader or promotion records — those are separate trust
//! owners.
//!
//! Callers: `wind-supervisor` has a function that turns an eligible bundle into
//! a release record — `ReleaseManifest::from_candidate` at
//! `apps/supervisor/src/releases.rs:41` — and the `wind-runtime` grader types an
//! `EvaluationPass` (`grader.rs:23`). **Neither has a production caller.** The
//! only call to `from_candidate` is `releases.rs:207`, inside the
//! `#[cfg(test)] mod tests` that opens at `releases.rs:131`; the grader is only
//! driven by `tests/system/wp12_evolution_memory.rs`. So this module — like
//! every other in the crate — is specified and compiled but never executed by a
//! production path. See the table in `lib.rs`.
//!
//! ## Two ways in, only one of which is safe
//!
//! [`CandidateBundle::transition`] is public and would happily let a caller
//! walk `Draft -> Built` on nothing but a lifecycle edge, producing a bundle
//! that claims a build it never ran. Five edges carry proof that only a named
//! method can check, and [`CandidateState::gated_method`] names them:
//! `record_build` (isolated environment, locks, deadline, artifact digests),
//! `pass_contract`, `start_evaluation`, `mark_beta_ready` (digest match), and
//! `activate_beta`. `transition` refuses exactly those and stays open for
//! rejection, deprecation, demotion, and the user acceptance / stable selection
//! the supervisor decides. Because the bundle is also `Deserialize`, a store
//! can hand back a `BUILT` bundle with no artifact at all, so `pass_contract`
//! re-checks the build evidence itself rather than trusting the state alone.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use wind_kernel::string_enum;

use crate::digest::digest_json;
use crate::EvolutionError;

string_enum!(
    /// Candidate lifecycle. Terminal states are `Stable`, `Rejected` and
    /// `Deprecated`.
    CandidateState {
        Draft => "DRAFT",
        Built => "BUILT",
        ContractPassed => "CONTRACT_PASSED",
        Evaluating => "EVALUATING",
        BetaReady => "BETA_READY",
        BetaActive => "BETA_ACTIVE",
        UserAccepted => "USER_ACCEPTED",
        Stable => "STABLE",
        Rejected => "REJECTED",
        Deprecated => "DEPRECATED",
    }
);

impl CandidateState {
    /// A terminal state never transitions further.
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            CandidateState::Stable | CandidateState::Rejected | CandidateState::Deprecated
        )
    }

    /// Whether the edge `self -> to` is allowed by the lifecycle.
    pub const fn allows(self, to: Self) -> bool {
        use CandidateState::{
            BetaActive, BetaReady, Built, ContractPassed, Deprecated, Draft, Evaluating, Rejected,
            Stable, UserAccepted,
        };
        matches!(
            (self, to),
            (Draft, Built)
                | (Draft, Rejected)
                | (Built, ContractPassed)
                | (Built, Rejected)
                | (ContractPassed, Evaluating)
                | (ContractPassed, Rejected)
                | (Evaluating, BetaReady)
                | (Evaluating, Rejected)
                | (BetaReady, BetaActive)
                | (BetaReady, Rejected)
                | (BetaReady, Deprecated)
                | (BetaActive, UserAccepted)
                | (BetaActive, BetaReady)
                | (BetaActive, Rejected)
                | (UserAccepted, Stable)
                | (UserAccepted, Rejected)
                | (Stable, Deprecated)
        )
    }

    /// The gated method that owns the edge `from -> to`, when that edge carries
    /// an evidence obligation only that method can check (a
    /// [`BuildOutcome`], a [`ContractReport`], an [`EvaluationPass`]).
    ///
    /// `allows()` alone is not enough to authorise such an edge: it describes
    /// the lifecycle, not the proof. Reaching one through
    /// [`CandidateBundle::transition`] would skip the proof, so `transition`
    /// refuses these five edges and names the method to call instead. Every
    /// other edge — rejection, deprecation, demotion, and the user acceptance
    /// and stable selection that the supervisor decides — stays open there.
    pub const fn gated_method(from: Self, to: Self) -> Option<&'static str> {
        match (from, to) {
            (Self::Draft, Self::Built) => Some("record_build"),
            (Self::Built, Self::ContractPassed) => Some("pass_contract"),
            (Self::ContractPassed, Self::Evaluating) => Some("start_evaluation"),
            (Self::Evaluating, Self::BetaReady) => Some("mark_beta_ready"),
            (Self::BetaReady, Self::BetaActive) => Some("activate_beta"),
            _ => None,
        }
    }
}

/// A pointer to a piece of provenance (test run, log, input digest).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvidenceRef {
    pub name: String,
    pub digest: String,
    pub kind: String,
}

/// The immutable description of a candidate. Every field that changes behavior
/// or inputs is bound here so the digest is a faithful identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateManifest {
    pub schema_version: u64,
    pub candidate_id: String,
    /// Revision the candidate was forked from.
    pub parent_revision: String,
    /// Hash of the source patch applied in the isolated worktree.
    pub patch_hash: String,
    /// Digest of the stable release this candidate is compared against.
    pub base_release_digest: String,
    pub runtime_hash: String,
    pub router_hash: String,
    /// Integration id -> pinned digest.
    pub integration_hashes: BTreeMap<String, String>,
    /// Skill pins (`id@version#digest`) resolved for the candidate.
    pub skill_pins: Vec<String>,
    pub config_digest: String,
    /// How the candidate's memory snapshot is handled at activation.
    pub memory_snapshot_policy: String,
    /// Independent evidence (tests, measurements) bound to this bundle.
    pub evidence: Vec<EvidenceRef>,
    /// Whether the stable release can roll back from this candidate.
    pub rollback_compatible: bool,
    pub created_by: String,
}

impl CandidateManifest {
    /// Fail-closed validation: an incomplete manifest never becomes a bundle.
    pub fn validate(&self) -> Result<(), EvolutionError> {
        let required = [
            ("candidate_id", self.candidate_id.as_str()),
            ("parent_revision", self.parent_revision.as_str()),
            ("patch_hash", self.patch_hash.as_str()),
            ("base_release_digest", self.base_release_digest.as_str()),
            ("runtime_hash", self.runtime_hash.as_str()),
            ("router_hash", self.router_hash.as_str()),
            ("config_digest", self.config_digest.as_str()),
            (
                "memory_snapshot_policy",
                self.memory_snapshot_policy.as_str(),
            ),
            ("created_by", self.created_by.as_str()),
        ];
        for (name, value) in required {
            if value.trim().is_empty() {
                return Err(EvolutionError::InvalidManifest {
                    subject: self.candidate_id.clone(),
                    detail: format!("{name} must not be empty"),
                });
            }
        }
        if self.schema_version == 0 {
            return Err(EvolutionError::InvalidManifest {
                subject: self.candidate_id.clone(),
                detail: "schema_version must be >= 1".to_string(),
            });
        }
        for (integration, digest) in &self.integration_hashes {
            if integration.trim().is_empty() || digest.trim().is_empty() {
                return Err(EvolutionError::InvalidManifest {
                    subject: self.candidate_id.clone(),
                    detail: "integration hashes need a non-empty id and digest".to_string(),
                });
            }
        }
        for pin in &self.skill_pins {
            if pin.trim().is_empty() {
                return Err(EvolutionError::InvalidManifest {
                    subject: self.candidate_id.clone(),
                    detail: "skill pins must not be empty".to_string(),
                });
            }
        }
        for evidence in &self.evidence {
            if evidence.name.trim().is_empty() || evidence.digest.trim().is_empty() {
                return Err(EvolutionError::InvalidManifest {
                    subject: self.candidate_id.clone(),
                    detail: "evidence needs a name and a digest".to_string(),
                });
            }
        }
        Ok(())
    }

    /// The bundle identity. Any field change yields a different digest.
    pub fn content_digest(&self) -> Result<String, EvolutionError> {
        self.validate()?;
        digest_json(self)
    }

    /// Whether every evidence reference is still bound to `bundle_digest`.
    pub fn evidence_is_bound(&self, bundle_digest: &str) -> bool {
        !self.evidence.is_empty() && self.content_digest().ok().as_deref() == Some(bundle_digest)
    }
}

/// What an isolated build produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildOutcome {
    pub artifact_digest: String,
    pub build_logs_digest: String,
    pub toolchain_lock: String,
    pub dependency_lock_digest: String,
    pub isolated_environment: bool,
    pub deadline_met: bool,
}

impl BuildOutcome {
    /// Validate that the build happened in the isolated environment with locks
    /// and inside the deadline, and that logs were redacted (a digest, not the
    /// raw log, is bound to the manifest).
    pub fn validate(&self) -> Result<(), EvolutionError> {
        if !self.isolated_environment {
            return Err(EvolutionError::InvalidManifest {
                subject: "build".to_string(),
                detail: "build must run in the isolated environment".to_string(),
            });
        }
        if !self.deadline_met {
            return Err(EvolutionError::ContractFailed {
                candidate: "build".to_string(),
                detail: "build exceeded its deadline".to_string(),
            });
        }
        for (name, value) in [
            ("artifact_digest", self.artifact_digest.as_str()),
            ("build_logs_digest", self.build_logs_digest.as_str()),
            ("toolchain_lock", self.toolchain_lock.as_str()),
            (
                "dependency_lock_digest",
                self.dependency_lock_digest.as_str(),
            ),
        ] {
            if value.trim().is_empty() {
                return Err(EvolutionError::InvalidManifest {
                    subject: "build".to_string(),
                    detail: format!("{name} must not be empty"),
                });
            }
        }
        Ok(())
    }
}

/// Result of running the contract and security suites before activation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractReport {
    pub contract_tests_passed: bool,
    pub security_tests_passed: bool,
    pub failed: Vec<String>,
}

impl ContractReport {
    pub fn passed(&self) -> bool {
        self.contract_tests_passed && self.security_tests_passed
    }
}

/// Result of the independent evaluation used to admit a candidate to beta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvaluationPass {
    pub candidate_digest: String,
    pub hard_gates_passed: bool,
    pub evidence_matches_artifact: bool,
    pub holdout_leaked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateEvent {
    pub state: CandidateState,
    pub at_ms: u64,
    pub reason: String,
}

/// An immutable candidate bundle plus its lifecycle record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateBundle {
    pub manifest: CandidateManifest,
    pub digest: String,
    pub state: CandidateState,
    pub artifact_digest: Option<String>,
    pub build_logs_digest: Option<String>,
    pub events: Vec<CandidateEvent>,
}

impl CandidateBundle {
    /// Create a `Draft` bundle. The digest is computed once and never changes.
    pub fn draft(manifest: CandidateManifest, at_ms: u64) -> Result<Self, EvolutionError> {
        let digest = manifest.content_digest()?;
        Ok(Self {
            manifest,
            digest,
            state: CandidateState::Draft,
            artifact_digest: None,
            build_logs_digest: None,
            events: vec![CandidateEvent {
                state: CandidateState::Draft,
                at_ms,
                reason: "candidate drafted from a hypothesis".to_string(),
            }],
        })
    }

    /// Apply an explicitly allowed lifecycle edge.
    ///
    /// Forward-progress edges that carry an evidence obligation are refused
    /// here: `Draft -> Built` without a validated [`BuildOutcome`], or
    /// `Evaluating -> BetaReady` without an [`EvaluationPass`], would leave a
    /// bundle claiming progress it never proved. Use the gated method named
    /// in [`CandidateState::gated_method`] for those.
    pub fn transition(
        &mut self,
        to: CandidateState,
        at_ms: u64,
        reason: impl Into<String>,
    ) -> Result<(), EvolutionError> {
        if !self.state.allows(to) {
            return Err(EvolutionError::IllegalTransition {
                candidate: self.manifest.candidate_id.clone(),
                from: self.state,
                to,
            });
        }
        if let Some(method) = CandidateState::gated_method(self.state, to) {
            return Err(EvolutionError::NotEligible {
                subject: self.manifest.candidate_id.clone(),
                reason: format!(
                    "{} -> {} carries an evidence obligation; call {method}() so it is checked",
                    self.state.as_str(),
                    to.as_str()
                ),
            });
        }
        self.apply_edge(to, at_ms, reason.into());
        Ok(())
    }

    /// Apply the edge itself. Only [`CandidateBundle::transition`] (for an
    /// ungated edge) and a gated method that has just checked its own evidence
    /// call this.
    fn apply_edge(&mut self, to: CandidateState, at_ms: u64, reason: String) {
        self.state = to;
        self.events.push(CandidateEvent {
            state: to,
            at_ms,
            reason,
        });
    }

    /// Record a successful isolated build and move to `Built`.
    pub fn record_build(
        &mut self,
        outcome: &BuildOutcome,
        at_ms: u64,
    ) -> Result<(), EvolutionError> {
        if self.state != CandidateState::Draft {
            return Err(EvolutionError::IllegalTransition {
                candidate: self.manifest.candidate_id.clone(),
                from: self.state,
                to: CandidateState::Built,
            });
        }
        outcome.validate()?;
        self.artifact_digest = Some(outcome.artifact_digest.clone());
        self.build_logs_digest = Some(outcome.build_logs_digest.clone());
        self.apply_edge(
            CandidateState::Built,
            at_ms,
            "isolated build complete".to_string(),
        );
        Ok(())
    }

    /// Move to `ContractPassed`, or reject on a failed contract/security suite.
    pub fn pass_contract(
        &mut self,
        report: &ContractReport,
        at_ms: u64,
    ) -> Result<(), EvolutionError> {
        if self.state != CandidateState::Built {
            return Err(EvolutionError::IllegalTransition {
                candidate: self.manifest.candidate_id.clone(),
                from: self.state,
                to: CandidateState::ContractPassed,
            });
        }
        // The in-memory transition guard does not cover a bundle that arrived
        // through `Deserialize` claiming BUILT with no artifact, so the build
        // evidence is re-checked here. Contract results are about *some*
        // artifact; binding them to a candidate that never built is a forgery.
        if self.artifact_digest.is_none() || self.build_logs_digest.is_none() {
            return Err(EvolutionError::NotEligible {
                subject: self.manifest.candidate_id.clone(),
                reason: "candidate carries no build evidence to test a contract against"
                    .to_string(),
            });
        }
        if !report.passed() {
            let detail = if report.failed.is_empty() {
                "contract or security suite failed".to_string()
            } else {
                report.failed.join(", ")
            };
            return self.transition(
                CandidateState::Rejected,
                at_ms,
                format!("contract failed: {detail}"),
            );
        }
        self.apply_edge(
            CandidateState::ContractPassed,
            at_ms,
            "contract and security tests pass".to_string(),
        );
        Ok(())
    }

    /// Enter independent evaluation.
    pub fn start_evaluation(&mut self, at_ms: u64) -> Result<(), EvolutionError> {
        if self.state != CandidateState::ContractPassed {
            return Err(EvolutionError::IllegalTransition {
                candidate: self.manifest.candidate_id.clone(),
                from: self.state,
                to: CandidateState::Evaluating,
            });
        }
        self.apply_edge(
            CandidateState::Evaluating,
            at_ms,
            "independent evaluation".to_string(),
        );
        Ok(())
    }

    /// Admit to beta, or reject when a hard gate failed, evidence is stale or
    /// the holdout leaked.
    pub fn mark_beta_ready(
        &mut self,
        pass: &EvaluationPass,
        at_ms: u64,
    ) -> Result<(), EvolutionError> {
        if self.state != CandidateState::Evaluating {
            return Err(EvolutionError::IllegalTransition {
                candidate: self.manifest.candidate_id.clone(),
                from: self.state,
                to: CandidateState::BetaReady,
            });
        }
        if pass.candidate_digest != self.digest {
            return Err(EvolutionError::DigestMismatch {
                subject: self.manifest.candidate_id.clone(),
                expected: self.digest.clone(),
                actual: pass.candidate_digest.clone(),
            });
        }
        if !pass.hard_gates_passed || !pass.evidence_matches_artifact || pass.holdout_leaked {
            let reason = if !pass.hard_gates_passed {
                "a hard safety/correctness gate failed"
            } else if pass.holdout_leaked {
                "holdout leaked to the candidate"
            } else {
                "evidence does not match the built artifact"
            };
            return self.transition(
                CandidateState::Rejected,
                at_ms,
                format!("evaluation rejected: {reason}"),
            );
        }
        self.apply_edge(
            CandidateState::BetaReady,
            at_ms,
            "independent evaluation passed".to_string(),
        );
        Ok(())
    }

    /// Activate the candidate inside the beta zone.
    pub fn activate_beta(&mut self, at_ms: u64) -> Result<(), EvolutionError> {
        if self.state != CandidateState::BetaReady {
            return Err(EvolutionError::IllegalTransition {
                candidate: self.manifest.candidate_id.clone(),
                from: self.state,
                to: CandidateState::BetaActive,
            });
        }
        self.apply_edge(
            CandidateState::BetaActive,
            at_ms,
            "beta activation".to_string(),
        );
        Ok(())
    }

    /// Reject a candidate with a finite reason from any non-terminal state.
    pub fn reject(&mut self, reason: impl Into<String>, at_ms: u64) -> Result<(), EvolutionError> {
        self.transition(CandidateState::Rejected, at_ms, reason)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(id: &str) -> CandidateManifest {
        CandidateManifest {
            schema_version: 1,
            candidate_id: id.to_string(),
            parent_revision: "rev-1".to_string(),
            patch_hash: "sha256:patch".to_string(),
            base_release_digest: "sha256:base".to_string(),
            runtime_hash: "sha256:runtime".to_string(),
            router_hash: "sha256:router".to_string(),
            integration_hashes: BTreeMap::new(),
            skill_pins: vec!["repo-tour@1.0.0#sha256:x".to_string()],
            config_digest: "sha256:config".to_string(),
            memory_snapshot_policy: "isolated".to_string(),
            evidence: vec![EvidenceRef {
                name: "contract".to_string(),
                digest: "sha256:e".to_string(),
                kind: "test".to_string(),
            }],
            rollback_compatible: true,
            created_by: "agent".to_string(),
        }
    }

    fn build() -> BuildOutcome {
        BuildOutcome {
            artifact_digest: "sha256:artifact".to_string(),
            build_logs_digest: "sha256:logs".to_string(),
            toolchain_lock: "1.97".to_string(),
            dependency_lock_digest: "sha256:lock".to_string(),
            isolated_environment: true,
            deadline_met: true,
        }
    }

    #[test]
    fn digest_changes_with_content_and_evidence_binds() {
        let first = CandidateBundle::draft(manifest("c1"), 0).unwrap();
        let mut changed = manifest("c1");
        changed.router_hash = "sha256:other".to_string();
        let second = CandidateBundle::draft(changed, 0).unwrap();
        assert_ne!(first.digest, second.digest);
        assert!(first.manifest.evidence_is_bound(&first.digest));
    }

    #[test]
    fn lifecycle_rejects_skipped_and_terminal_edges() {
        let mut bundle = CandidateBundle::draft(manifest("c1"), 0).unwrap();
        assert!(matches!(
            bundle.transition(CandidateState::BetaReady, 1, "skip"),
            Err(EvolutionError::IllegalTransition { .. })
        ));
        bundle.record_build(&build(), 1).unwrap();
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
                &EvaluationPass {
                    candidate_digest: bundle.digest.clone(),
                    hard_gates_passed: true,
                    evidence_matches_artifact: true,
                    holdout_leaked: false,
                },
                4,
            )
            .unwrap();
        assert_eq!(bundle.state, CandidateState::BetaReady);
        assert!(CandidateState::Stable.is_terminal());
        assert!(!CandidateState::BetaActive.is_terminal());
    }

    #[test]
    fn transition_cannot_skip_the_validated_isolated_build() {
        let mut bundle = CandidateBundle::draft(manifest("c1"), 0).unwrap();
        assert!(
            bundle
                .transition(CandidateState::Built, 1, "skip the isolated build")
                .is_err(),
            "Draft -> Built carries a BuildOutcome obligation and must go through record_build"
        );
        assert_eq!(bundle.state, CandidateState::Draft);
        assert!(bundle.artifact_digest.is_none());
        assert_eq!(bundle.events.len(), 1, "a refused edge records no event");
    }

    #[test]
    fn every_evidence_bearing_edge_is_owned_by_its_gated_method() {
        // Each edge below is a forward-progress edge whose precondition is
        // evidence only that method can check. `transition` is the escape
        // hatch for Rejected/Deprecated/demotion, never for these.
        for (from, to) in [
            (CandidateState::Draft, CandidateState::Built),
            (CandidateState::Built, CandidateState::ContractPassed),
            (CandidateState::ContractPassed, CandidateState::Evaluating),
            (CandidateState::Evaluating, CandidateState::BetaReady),
            (CandidateState::BetaReady, CandidateState::BetaActive),
        ] {
            let mut bundle = CandidateBundle::draft(manifest("c1"), 0).unwrap();
            bundle.state = from;
            assert!(
                bundle.transition(to, 1, "shortcut").is_err(),
                "{:?} -> {:?} must not be reachable through transition",
                from,
                to
            );
            assert_eq!(bundle.state, from);
        }
    }

    #[test]
    fn a_failed_build_outcome_does_not_reach_built() {
        let mut outcome = build();
        outcome.isolated_environment = false;
        let mut bundle = CandidateBundle::draft(manifest("c1"), 0).unwrap();
        assert!(bundle.record_build(&outcome, 1).is_err());
        assert_eq!(bundle.state, CandidateState::Draft);
        assert!(bundle.artifact_digest.is_none());
    }

    #[test]
    fn a_deserialized_built_bundle_without_an_artifact_cannot_pass_contract() {
        // CandidateBundle is Deserialize, so a bundle loaded from a store can
        // claim BUILT with no artifact. The in-memory transition guard does not
        // cover that, so pass_contract re-checks the build evidence itself.
        let bundle = CandidateBundle::draft(manifest("c1"), 0).unwrap();
        let json = serde_json::to_string(&bundle).unwrap();
        let mut forged: CandidateBundle = serde_json::from_str(&json).unwrap();
        forged.state = CandidateState::Built;
        assert!(forged.artifact_digest.is_none());
        assert!(
            forged
                .pass_contract(
                    &ContractReport {
                        contract_tests_passed: true,
                        security_tests_passed: true,
                        failed: vec![],
                    },
                    1,
                )
                .is_err(),
            "contract results cannot be bound to a candidate that never built"
        );
        assert_eq!(forged.state, CandidateState::Built);
    }

    #[test]
    fn a_failed_contract_rejects_the_candidate() {
        let mut bundle = CandidateBundle::draft(manifest("c1"), 0).unwrap();
        bundle.record_build(&build(), 1).unwrap();
        bundle
            .pass_contract(
                &ContractReport {
                    contract_tests_passed: true,
                    security_tests_passed: false,
                    failed: vec!["sandbox escape".to_string()],
                },
                2,
            )
            .unwrap();
        assert_eq!(bundle.state, CandidateState::Rejected);
    }
}
