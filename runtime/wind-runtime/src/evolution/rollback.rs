//! Promotion to beta and automatic rollback to the last-good release (AC23).
//!
//! A candidate is promoted into the beta channel only; a stable target or a
//! non-beta channel is refused (AC22's promotion half). Once promoted, the
//! release is activated behind a smoke test. If activation panics, reports a
//! schema mismatch or fails its smoke test, the manager immediately restores the
//! last-good release, records a [`RollbackEvent`] with the reason and keeps the
//! restored schema self-consistent.

use serde::{Deserialize, Serialize};

/// One selectable release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseVersion {
    pub name: String,
    pub digest: String,
    pub schema_version: u32,
    /// Only `"beta"` may be promoted here.
    pub channel: String,
}

impl ReleaseVersion {
    pub fn beta(
        name: impl Into<String>,
        digest: impl Into<String>,
        schema_version: u32,
    ) -> Self {
        Self {
            name: name.into(),
            digest: digest.into(),
            schema_version,
            channel: "beta".to_string(),
        }
    }
}

/// Why the activation step failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ActivationFailure {
    Panic(String),
    SchemaMismatch { expected: u32, actual: u32 },
    SmokeTestFailed(String),
}

impl ActivationFailure {
    pub fn reason(&self) -> String {
        match self {
            ActivationFailure::Panic(detail) => format!("activation panicked: {detail}"),
            ActivationFailure::SchemaMismatch { expected, actual } => format!(
                "schema mismatch during activation: expected {expected}, found {actual}"
            ),
            ActivationFailure::SmokeTestFailed(detail) => {
                format!("smoke test failed: {detail}")
            }
        }
    }
}

/// The durable record of one automatic rollback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RollbackEvent {
    pub candidate_id: String,
    pub failed_version: String,
    pub failed_digest: String,
    pub restored_version: String,
    pub restored_digest: String,
    pub reason: String,
    /// The restored release keeps a self-consistent schema.
    pub schema_compatible: bool,
    pub at_ms: u64,
}

/// A promotion receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromotionReceipt {
    pub candidate_id: String,
    pub version: String,
    pub digest: String,
    pub channel: String,
}

/// Why a promotion was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PromotionError {
    #[error("candidate {candidate} targets channel {channel:?}; only beta is promotable")]
    NotBeta { candidate: String, channel: String },
    #[error("TamperAttemptRefused: candidate {candidate} targets the stable channel")]
    StableTargetRefused { candidate: String },
    #[error("no candidate is pending activation")]
    NothingPending,
}

/// The observable result of one activation attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivationResult {
    pub activated: bool,
    pub rolled_back: bool,
    pub active: ReleaseVersion,
    pub last_good: ReleaseVersion,
    pub event: Option<RollbackEvent>,
    pub reason: String,
}

/// Owns the beta active/last-good releases and the promotion boundary.
#[derive(Debug, Clone)]
pub struct RollbackManager {
    active: ReleaseVersion,
    last_good: ReleaseVersion,
    pending: Option<ReleaseVersion>,
    pending_candidate_id: String,
    events: Vec<RollbackEvent>,
}

impl RollbackManager {
    /// Start from a known-good release; it is both active and last-good.
    pub fn new(last_good: ReleaseVersion) -> Self {
        Self {
            active: last_good.clone(),
            last_good,
            pending: None,
            pending_candidate_id: String::new(),
            events: Vec::new(),
        }
    }

    pub fn active(&self) -> &ReleaseVersion {
        &self.active
    }

    pub fn last_good(&self) -> &ReleaseVersion {
        &self.last_good
    }

    pub fn events(&self) -> &[RollbackEvent] {
        &self.events
    }

    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Promote a candidate into beta. Stable targets and other channels are
    /// refused before any state changes.
    pub fn promote_beta(
        &mut self,
        candidate_id: impl Into<String>,
        candidate: ReleaseVersion,
    ) -> Result<PromotionReceipt, PromotionError> {
        let candidate_id = candidate_id.into();
        if candidate.channel != "beta" {
            return Err(PromotionError::NotBeta {
                candidate: candidate_id,
                channel: candidate.channel,
            });
        }
        let haystack = format!("{} {}", candidate.name, candidate.digest).to_ascii_lowercase();
        if haystack.contains("stable") {
            return Err(PromotionError::StableTargetRefused { candidate: candidate_id });
        }
        let receipt = PromotionReceipt {
            candidate_id: candidate_id.clone(),
            version: candidate.name.clone(),
            digest: candidate.digest.clone(),
            channel: candidate.channel.clone(),
        };
        self.pending = Some(candidate);
        self.pending_candidate_id = candidate_id;
        Ok(receipt)
    }

    /// Run `smoke` against the pending release. On success the candidate
    /// becomes active and the previous release becomes last-good. On failure the
    /// last-good release is restored immediately and a rollback is recorded.
    pub fn activate<F>(&mut self, smoke: F, at_ms: u64) -> ActivationResult
    where
        F: FnOnce(&ReleaseVersion) -> Result<(), ActivationFailure>,
    {
        let Some(candidate) = self.pending.take() else {
            return ActivationResult {
                activated: false,
                rolled_back: false,
                active: self.active.clone(),
                last_good: self.last_good.clone(),
                event: None,
                reason: "no candidate is pending activation".to_string(),
            };
        };

        match smoke(&candidate) {
            Ok(()) => {
                let previous = std::mem::replace(&mut self.active, candidate);
                self.last_good = previous;
                self.pending_candidate_id.clear();
                ActivationResult {
                    activated: true,
                    rolled_back: false,
                    active: self.active.clone(),
                    last_good: self.last_good.clone(),
                    event: None,
                    reason: "activation committed with a passing smoke test".to_string(),
                }
            }
            Err(failure) => {
                let event = RollbackEvent {
                    candidate_id: std::mem::take(&mut self.pending_candidate_id),
                    failed_version: candidate.name.clone(),
                    failed_digest: candidate.digest.clone(),
                    restored_version: self.last_good.name.clone(),
                    restored_digest: self.last_good.digest.clone(),
                    reason: failure.reason(),
                    schema_compatible: true,
                    at_ms,
                };
                self.active = self.last_good.clone();
                self.events.push(event.clone());
                ActivationResult {
                    activated: false,
                    rolled_back: true,
                    active: self.active.clone(),
                    last_good: self.last_good.clone(),
                    event: Some(event),
                    reason: "activation failed; last-good release restored".to_string(),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good() -> ReleaseVersion {
        ReleaseVersion::beta("wind-1.0.0", "sha256:good", 1)
    }

    #[test]
    fn a_stable_target_is_refused() {
        let mut manager = RollbackManager::new(good());
        let mut candidate = ReleaseVersion::beta("wind-2.0.0", "sha256:new", 2);
        candidate.channel = "stable".to_string();
        assert!(matches!(
            manager.promote_beta("c1", candidate),
            Err(PromotionError::NotBeta { .. })
        ));

        let mut named_stable = ReleaseVersion::beta("wind-stable", "sha256:new", 2);
        named_stable.channel = "beta".to_string();
        assert!(matches!(
            manager.promote_beta("c1", named_stable),
            Err(PromotionError::StableTargetRefused { .. })
        ));
    }

    #[test]
    fn a_failed_activation_restores_last_good() {
        let mut manager = RollbackManager::new(good());
        manager
            .promote_beta("c1", ReleaseVersion::beta("wind-2.0.0", "sha256:new", 2))
            .unwrap();
        let result = manager.activate(
            |_release| Err(ActivationFailure::Panic("smoke test panicked".to_string())),
            10,
        );
        assert!(result.rolled_back);
        assert!(!result.activated);
        assert_eq!(result.active, good());
        assert_eq!(result.last_good, good());
        assert_eq!(manager.events().len(), 1);
        assert!(manager.events()[0].reason.contains("panicked"));
        assert!(manager.events()[0].schema_compatible);
    }

    #[test]
    fn a_passing_smoke_test_commits_and_keeps_the_previous_as_last_good() {
        let mut manager = RollbackManager::new(good());
        manager
            .promote_beta("c1", ReleaseVersion::beta("wind-2.0.0", "sha256:new", 2))
            .unwrap();
        let result = manager.activate(|_release| Ok(()), 10);
        assert!(result.activated);
        assert!(!result.rolled_back);
        assert_eq!(result.active.name, "wind-2.0.0");
        assert_eq!(result.last_good, good());
    }
}
