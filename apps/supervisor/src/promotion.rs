//! Promotion authority: only an explicit, authenticated user action can move a
//! tested artifact to stable (WA09.P4.T3/T4, P5).
//!
//! The supervisor verifies four independent things before it writes the stable
//! selection:
//!
//! 1. the actor is a real user, not a candidate or a beta IPC peer;
//! 2. a user acceptance record exists and its identity matches the actor;
//! 3. the accepted digest, the candidate digest and the artifact digest all
//!    agree — a swapped artifact is refused;
//! 4. the schema transition and rollback compatibility are proven.
//!
//! A forged UI event or a candidate IPC call cannot produce a `User` actor.

use serde::{Deserialize, Serialize};
use wind_kernel::string_enum;

use crate::releases::{ReleaseManifest, ReleaseRegistry};

string_enum!(
    /// Who is asking to promote.
    ActorKind {
        User => "USER",
        Candidate => "CANDIDATE",
        BetaIpc => "BETA_IPC",
        Supervisor => "SUPERVISOR",
    }
);

/// An authenticated actor. `identity` is empty for a non-user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Actor {
    pub kind: ActorKind,
    pub identity: String,
}

impl Actor {
    pub fn user(identity: impl Into<String>) -> Self {
        Self {
            kind: ActorKind::User,
            identity: identity.into(),
        }
    }

    pub fn candidate(identity: impl Into<String>) -> Self {
        Self {
            kind: ActorKind::Candidate,
            identity: identity.into(),
        }
    }

    pub fn beta_ipc(identity: impl Into<String>) -> Self {
        Self {
            kind: ActorKind::BetaIpc,
            identity: identity.into(),
        }
    }

    pub fn is_user(&self) -> bool {
        self.kind == ActorKind::User && !self.identity.trim().is_empty()
    }
}

/// The record the beta UI creates when a user accepts an artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserAcceptanceRecord {
    pub candidate_id: String,
    pub candidate_digest: String,
    pub artifact_digest: String,
    pub user_identity: String,
    pub accepted_at_ms: u64,
}

/// A proven schema transition (expand/contract or an explicit restore plan).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchemaCompatibility {
    pub from: u64,
    pub to: u64,
    pub compatible: bool,
    pub migration: String,
}

/// One promotion request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromotionRequest {
    pub release_id: String,
    pub candidate_id: String,
    pub candidate_digest: String,
    pub artifact_digest: String,
    pub actor: Actor,
    pub acceptance: Option<UserAcceptanceRecord>,
    pub schema: SchemaCompatibility,
    pub rollback_compatible: bool,
}

string_enum!(
    /// Why a promotion was refused.
    PromotionRejection {
        NotAuthorized => "NOT_AUTHORIZED",
        MissingAcceptance => "MISSING_ACCEPTANCE",
        DigestMismatch => "DIGEST_MISMATCH",
        IdentityMismatch => "IDENTITY_MISMATCH",
        SchemaIncompatible => "SCHEMA_INCOMPATIBLE",
        NotRollbackCompatible => "NOT_ROLLBACK_COMPATIBLE",
        InvalidAcceptanceTime => "INVALID_ACCEPTANCE_TIME",
    }
);

/// The promotion decision. `Rejected` never mutates the registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromotionDecision {
    Promoted {
        release: ReleaseManifest,
    },
    Rejected {
        code: PromotionRejection,
        reason: String,
    },
}

impl PromotionDecision {
    pub fn is_promoted(&self) -> bool {
        matches!(self, PromotionDecision::Promoted { .. })
    }

    pub fn rejection_code(&self) -> Option<PromotionRejection> {
        match self {
            PromotionDecision::Rejected { code, .. } => Some(*code),
            PromotionDecision::Promoted { .. } => None,
        }
    }
}

fn reject(code: PromotionRejection, reason: impl Into<String>) -> PromotionDecision {
    PromotionDecision::Rejected {
        code,
        reason: reason.into(),
    }
}

/// Verify a promotion request and, only on success, atomically select the stable
/// release. Any failure leaves the registry untouched.
pub fn promote(
    registry: &mut ReleaseRegistry,
    request: &PromotionRequest,
    now_ms: u64,
) -> PromotionDecision {
    if !request.actor.is_user() {
        return reject(
            PromotionRejection::NotAuthorized,
            "promotion requires an authenticated user action",
        );
    }
    let Some(acceptance) = &request.acceptance else {
        return reject(
            PromotionRejection::MissingAcceptance,
            "no user acceptance record for this candidate",
        );
    };
    if acceptance.user_identity != request.actor.identity {
        return reject(
            PromotionRejection::IdentityMismatch,
            "acceptance identity does not match the actor",
        );
    }
    if acceptance.candidate_id != request.candidate_id
        || acceptance.candidate_digest != request.candidate_digest
        || acceptance.artifact_digest != request.artifact_digest
    {
        return reject(
            PromotionRejection::DigestMismatch,
            "accepted artifact does not match the requested release",
        );
    }
    if acceptance.accepted_at_ms > now_ms {
        return reject(
            PromotionRejection::InvalidAcceptanceTime,
            "acceptance time is in the future",
        );
    }
    if !request.schema.compatible {
        return reject(
            PromotionRejection::SchemaIncompatible,
            format!(
                "schema {} -> {} is not compatible",
                request.schema.from, request.schema.to
            ),
        );
    }
    if !request.rollback_compatible {
        return reject(
            PromotionRejection::NotRollbackCompatible,
            "release is not rollback compatible",
        );
    }

    let release = ReleaseManifest {
        release_id: request.release_id.clone(),
        candidate_id: request.candidate_id.clone(),
        candidate_digest: request.candidate_digest.clone(),
        artifact_digest: request.artifact_digest.clone(),
        parent_release_digest: registry.stable_digest().map(str::to_string),
        schema_version: request.schema.to,
        rollback_compatible: request.rollback_compatible,
    };
    registry.select_stable(release.clone());
    PromotionDecision::Promoted { release }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn acceptance(artifact: &str) -> UserAcceptanceRecord {
        UserAcceptanceRecord {
            candidate_id: "c1".to_string(),
            candidate_digest: "sha256:c1".to_string(),
            artifact_digest: artifact.to_string(),
            user_identity: "alice".to_string(),
            accepted_at_ms: 10,
        }
    }

    fn request() -> PromotionRequest {
        PromotionRequest {
            release_id: "r1".to_string(),
            candidate_id: "c1".to_string(),
            candidate_digest: "sha256:c1".to_string(),
            artifact_digest: "sha256:a1".to_string(),
            actor: Actor::user("alice"),
            acceptance: Some(acceptance("sha256:a1")),
            schema: SchemaCompatibility {
                from: 1,
                to: 2,
                compatible: true,
                migration: "expand".to_string(),
            },
            rollback_compatible: true,
        }
    }

    #[test]
    fn a_candidate_actor_cannot_promote() {
        let mut registry = ReleaseRegistry::new();
        let mut req = request();
        req.actor = Actor::candidate("c1");
        let decision = promote(&mut registry, &req, 100);
        assert_eq!(
            decision.rejection_code(),
            Some(PromotionRejection::NotAuthorized)
        );
        assert!(registry.stable.is_none());
    }

    #[test]
    fn a_swapped_artifact_is_refused() {
        let mut registry = ReleaseRegistry::new();
        let mut req = request();
        req.artifact_digest = "sha256:swapped".to_string();
        let decision = promote(&mut registry, &req, 100);
        assert_eq!(
            decision.rejection_code(),
            Some(PromotionRejection::DigestMismatch)
        );
        assert!(registry.stable.is_none());
    }

    #[test]
    fn a_verified_user_acceptance_promotes() {
        let mut registry = ReleaseRegistry::new();
        let decision = promote(&mut registry, &request(), 100);
        assert!(decision.is_promoted());
        assert_eq!(
            registry.stable.as_ref().unwrap().artifact_digest,
            "sha256:a1"
        );
    }
}
