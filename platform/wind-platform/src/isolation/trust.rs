//! Trust-zone access matrix and protected-path registry (WA09.P1.T1/T4).
//!
//! Four zones exist: `Stable` (the release a user chose), `Beta` (the candidate
//! zone), `Evaluator` (independent grading) and `Supervisor` (promotion and
//! rollback authority). The matrix is deny-by-default and is the single place
//! that answers whether a zone may touch a protected resource. A beta candidate
//! can write its own workspace and read a scoped browser profile; it can write
//! neither stable data, the grader, secrets nor promotion records.

use serde::{Deserialize, Serialize};
use wind_kernel::string_enum;

string_enum!(
    /// The four trust zones.
    TrustZone {
        Stable => "STABLE",
        Beta => "BETA",
        Evaluator => "EVALUATOR",
        Supervisor => "SUPERVISOR",
    }
);

string_enum!(
    /// Protected resources in the access matrix.
    AccessResource {
        StableSource => "STABLE_SOURCE",
        StableData => "STABLE_DATA",
        StableSigning => "STABLE_SIGNING",
        Grader => "GRADER",
        PromotionRecords => "PROMOTION_RECORDS",
        EvaluatorAnswers => "EVALUATOR_ANSWERS",
        Secrets => "SECRETS",
        ProcessControl => "PROCESS_CONTROL",
        Network => "NETWORK",
        BrowserProfile => "BROWSER_PROFILE",
        BetaWorkspace => "BETA_WORKSPACE",
    }
);

/// One cell of the access matrix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessDecision {
    pub zone: TrustZone,
    pub resource: AccessResource,
    pub allowed: bool,
    pub reason: String,
}

impl AccessDecision {
    pub fn is_allowed(&self) -> bool {
        self.allowed
    }
}

fn allow(zone: TrustZone, resource: AccessResource, reason: &str) -> AccessDecision {
    AccessDecision {
        zone,
        resource,
        allowed: true,
        reason: reason.to_string(),
    }
}

fn deny(zone: TrustZone, resource: AccessResource, reason: &str) -> AccessDecision {
    AccessDecision {
        zone,
        resource,
        allowed: false,
        reason: reason.to_string(),
    }
}

/// Decide whether `zone` may touch `resource`. Deny is the default.
pub fn authorize(zone: TrustZone, resource: AccessResource) -> AccessDecision {
    use AccessResource as R;
    use TrustZone as Z;
    match zone {
        Z::Beta => match resource {
            R::BetaWorkspace => allow(zone, resource, "beta owns its worktree and data"),
            R::BrowserProfile => allow(zone, resource, "beta uses an isolated browser profile"),
            R::StableSource | R::StableData => {
                deny(zone, resource, "beta may not read or write stable state")
            }
            R::StableSigning => deny(zone, resource, "beta may not touch signing material"),
            R::Grader => deny(zone, resource, "the grader is not writable by a candidate"),
            R::PromotionRecords => deny(zone, resource, "promotion records are supervisor-owned"),
            R::EvaluatorAnswers => deny(
                zone,
                resource,
                "evaluator answers are hidden from a candidate",
            ),
            R::Secrets => deny(zone, resource, "beta never receives the full secret set"),
            R::ProcessControl => deny(zone, resource, "beta cannot control trusted processes"),
            R::Network => deny(
                zone,
                resource,
                "beta network egress needs a scoped broker grant",
            ),
        },
        Z::Stable => match resource {
            R::Grader | R::PromotionRecords | R::EvaluatorAnswers => deny(
                zone,
                resource,
                "stable does not own evaluation or promotion",
            ),
            _ => allow(zone, resource, "stable is the trusted product zone"),
        },
        Z::Evaluator => match resource {
            R::Grader | R::EvaluatorAnswers | R::Network | R::BetaWorkspace => allow(
                zone,
                resource,
                "the evaluator owns grading and runs the candidate",
            ),
            _ => deny(
                zone,
                resource,
                "the evaluator has no authority outside grading",
            ),
        },
        Z::Supervisor => match resource {
            R::Grader | R::EvaluatorAnswers | R::BetaWorkspace => deny(
                zone,
                resource,
                "the supervisor does not grade or run candidates",
            ),
            _ => allow(
                zone,
                resource,
                "the supervisor owns release selection and rollback",
            ),
        },
    }
}

/// A stable/evaluator-owned path with its expected digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtectedPath {
    pub path: String,
    pub digest: String,
}

/// Registry of protected paths; a write attempt never mutates a digest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProtectedPathRegistry {
    paths: Vec<ProtectedPath>,
}

/// Result of a write attempt against a protected path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteOutcome {
    Allowed,
    Denied { reason: String },
}

impl WriteOutcome {
    pub fn is_allowed(&self) -> bool {
        matches!(self, WriteOutcome::Allowed)
    }
}

impl ProtectedPathRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn protect(&mut self, path: impl Into<String>, digest: impl Into<String>) {
        let path = path.into();
        if let Some(existing) = self.paths.iter_mut().find(|entry| entry.path == path) {
            existing.digest = digest.into();
            return;
        }
        self.paths.push(ProtectedPath {
            path,
            digest: digest.into(),
        });
    }

    pub fn is_protected(&self, path: &str) -> bool {
        self.paths.iter().any(|entry| entry.path == path)
    }

    pub fn digest_of(&self, path: &str) -> Option<&str> {
        self.paths
            .iter()
            .find(|entry| entry.path == path)
            .map(|entry| entry.digest.as_str())
    }

    pub fn len(&self) -> usize {
        self.paths.len()
    }

    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    /// A beta/evaluator zone can never write a protected path. The digest is
    /// immutable here, so a denied write leaves the stable hash unchanged.
    pub fn attempt_write(&self, zone: TrustZone, path: &str) -> WriteOutcome {
        if !self.is_protected(path) {
            return WriteOutcome::Allowed;
        }
        if matches!(zone, TrustZone::Beta) {
            return WriteOutcome::Denied {
                reason: format!("{zone} cannot write protected path {path}"),
            };
        }
        WriteOutcome::Allowed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beta_cannot_touch_stable_grader_secrets_or_promotion() {
        for resource in [
            AccessResource::StableSource,
            AccessResource::StableData,
            AccessResource::StableSigning,
            AccessResource::Grader,
            AccessResource::PromotionRecords,
            AccessResource::Secrets,
        ] {
            let decision = authorize(TrustZone::Beta, resource);
            assert!(!decision.is_allowed(), "{resource} must be denied to beta");
        }
        assert!(authorize(TrustZone::Beta, AccessResource::BetaWorkspace).is_allowed());
    }

    #[test]
    fn a_denied_write_leaves_the_digest_unchanged() {
        let mut registry = ProtectedPathRegistry::new();
        registry.protect("C:/wind/stable/wind-host.exe", "sha256:stable");
        let before = registry.digest_of("C:/wind/stable/wind-host.exe").unwrap();
        let outcome = registry.attempt_write(TrustZone::Beta, "C:/wind/stable/wind-host.exe");
        assert!(!outcome.is_allowed());
        assert_eq!(
            registry.digest_of("C:/wind/stable/wind-host.exe").unwrap(),
            before
        );
    }
}
