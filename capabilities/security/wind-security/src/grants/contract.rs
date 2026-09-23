//! Resource grants checked by security and revalidated before an effect
//! (WA04.P3.T4).
//!
//! A grant authorizes a worker to use a resource through a specific lease. It
//! is checked at dispatch and *revalidated* immediately before the effect;
//! revoking the grant releases the arbiter's claim but does not prove an
//! external process has stopped, so the receipt records that uncertainty.

use serde::{Deserialize, Serialize};
use std::fmt;

wind_kernel::string_enum!(
    /// Grant scope mirrors the resource lease scope.
    GrantScope {
        Shared => "SHARED",
        Exclusive => "EXCLUSIVE",
    }
);

/// One granted resource for a worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceGrant {
    pub grant_id: String,
    pub resource: String,
    pub scope: GrantScope,
    pub lease_id: Option<String>,
    pub fencing_token: Option<u64>,
    pub expires_at_ms: Option<u64>,
}

/// The set of grants held by one assignment.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GrantSet {
    pub grants: Vec<ResourceGrant>,
}

/// What a worker wants to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantRequirement {
    pub resource: String,
    pub scope: GrantScope,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GrantDecision {
    Allowed { grant_id: String },
    Denied { reason: String },
}

impl GrantDecision {
    pub fn is_allowed(&self) -> bool {
        matches!(self, GrantDecision::Allowed { .. })
    }
}

/// Check a grant set. A missing, narrower or expired grant denies the action.
pub fn check(grants: &GrantSet, requirement: &GrantRequirement, now_ms: u64) -> GrantDecision {
    if requirement.resource.trim().is_empty() {
        return GrantDecision::Denied {
            reason: "resource is empty".to_string(),
        };
    }
    let mut saw_resource = false;
    for grant in &grants.grants {
        if grant.resource != requirement.resource {
            continue;
        }
        saw_resource = true;
        if let Some(expires) = grant.expires_at_ms {
            if now_ms >= expires {
                continue;
            }
        }
        // A shared requirement can be satisfied by either scope; an exclusive
        // requirement needs an exclusive grant.
        if requirement.scope == GrantScope::Exclusive && grant.scope != GrantScope::Exclusive {
            continue;
        }
        return GrantDecision::Allowed {
            grant_id: grant.grant_id.clone(),
        };
    }
    let reason = if saw_resource {
        "grant exists but is expired or too narrow for the requested scope".to_string()
    } else {
        "no grant for the requested resource".to_string()
    };
    GrantDecision::Denied { reason }
}

/// Authorization to run one effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectAuthorization {
    pub grant_id: String,
    pub resource: String,
    pub lease_id: Option<String>,
    pub fencing_token: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Revalidation {
    Valid,
    Revoked { reason: String },
    Expired { reason: String },
}

impl Revalidation {
    pub fn is_valid(&self) -> bool {
        matches!(self, Revalidation::Valid)
    }
}

/// Revalidate an authorization against the current grant set and lease state
/// immediately before the effect. `lease_active` is the arbiter's answer for
/// the lease/fencing token.
pub fn revalidate(
    grants: &GrantSet,
    authorization: &EffectAuthorization,
    now_ms: u64,
    lease_active: bool,
) -> Revalidation {
    let Some(grant) = grants
        .grants
        .iter()
        .find(|grant| grant.grant_id == authorization.grant_id)
    else {
        return Revalidation::Revoked {
            reason: "grant was revoked".to_string(),
        };
    };
    if grant.resource != authorization.resource {
        return Revalidation::Revoked {
            reason: "grant resource changed".to_string(),
        };
    }
    if let Some(expires) = grant.expires_at_ms {
        if now_ms >= expires {
            return Revalidation::Expired {
                reason: "grant expired".to_string(),
            };
        }
    }
    if !lease_active {
        return Revalidation::Revoked {
            reason: "resource lease is no longer active".to_string(),
        };
    }
    Revalidation::Valid
}

/// Receipt produced when a grant is revoked while an effect may be in flight.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevocationReceipt {
    pub grant_id: String,
    /// The grant is gone, but the external process may still be running.
    pub external_effect_unknown: bool,
    pub note: String,
}

impl RevocationReceipt {
    pub fn after_revocation(grant_id: impl Into<String>) -> Self {
        Self {
            grant_id: grant_id.into(),
            external_effect_unknown: true,
            note: "lease revoked; external process stop is not confirmed".to_string(),
        }
    }
}

impl fmt::Display for RevocationReceipt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "revocation receipt for {}", self.grant_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant(id: &str, resource: &str, scope: GrantScope) -> ResourceGrant {
        ResourceGrant {
            grant_id: id.to_string(),
            resource: resource.to_string(),
            scope,
            lease_id: Some(format!("lse_{id}")),
            fencing_token: Some(1),
            expires_at_ms: None,
        }
    }

    #[test]
    fn an_ungranted_resource_is_denied() {
        let set = GrantSet {
            grants: vec![grant("g1", "editor:c:/a", GrantScope::Exclusive)],
        };
        let decision = check(
            &set,
            &GrantRequirement {
                resource: "editor:c:/b".to_string(),
                scope: GrantScope::Shared,
            },
            0,
        );
        assert!(!decision.is_allowed());
    }

    #[test]
    fn an_exclusive_requirement_needs_an_exclusive_grant() {
        let set = GrantSet {
            grants: vec![grant("g1", "gpu:gpu0", GrantScope::Shared)],
        };
        assert!(!check(
            &set,
            &GrantRequirement {
                resource: "gpu:gpu0".to_string(),
                scope: GrantScope::Exclusive,
            },
            0,
        )
        .is_allowed());
        let exclusive = GrantSet {
            grants: vec![grant("g2", "gpu:gpu0", GrantScope::Exclusive)],
        };
        assert!(check(
            &exclusive,
            &GrantRequirement {
                resource: "gpu:gpu0".to_string(),
                scope: GrantScope::Exclusive,
            },
            0,
        )
        .is_allowed());
    }

    #[test]
    fn an_expired_grant_is_denied() {
        let mut expired = grant("g1", "disk:c:", GrantScope::Exclusive);
        expired.expires_at_ms = Some(100);
        let set = GrantSet {
            grants: vec![expired],
        };
        assert!(!check(
            &set,
            &GrantRequirement {
                resource: "disk:c:".to_string(),
                scope: GrantScope::Exclusive,
            },
            200,
        )
        .is_allowed());
    }

    #[test]
    fn revalidation_before_the_effect_catches_a_stale_lease() {
        let set = GrantSet {
            grants: vec![grant("g1", "editor:c:/a", GrantScope::Exclusive)],
        };
        let authorization = EffectAuthorization {
            grant_id: "g1".to_string(),
            resource: "editor:c:/a".to_string(),
            lease_id: Some("lse_g1".to_string()),
            fencing_token: Some(1),
        };
        assert_eq!(
            revalidate(&set, &authorization, 0, true),
            Revalidation::Valid
        );
        assert!(matches!(
            revalidate(&set, &authorization, 0, false),
            Revalidation::Revoked { .. }
        ));
    }

    #[test]
    fn revocation_admits_the_external_effect_is_unknown() {
        let receipt = RevocationReceipt::after_revocation("g1");
        assert!(receipt.external_effect_unknown);
    }
}
