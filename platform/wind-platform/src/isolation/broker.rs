//! Credential broker with scoped, budgeted, expiring grants (WA09.P1.T3, T04).
//!
//! A beta candidate never receives the full secret set. The broker issues a
//! grant bounded by a scope, a budget and an expiry, and the quota authority
//! router consults it. Rotating a key is allowed but can never raise the
//! budget: a candidate cannot rotate keys to multiply its quota.

use serde::{Deserialize, Serialize};

/// One scoped credential grant. The secret material is never stored here — only
/// the grant, its key id and its budget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialGrant {
    pub grant_id: String,
    pub scope: String,
    pub budget_micros: u64,
    pub spent_micros: u64,
    pub expires_at_ms: u64,
    pub revoked: bool,
    pub key_id: String,
}

impl CredentialGrant {
    pub fn remaining_micros(&self) -> u64 {
        self.budget_micros.saturating_sub(self.spent_micros)
    }
}

/// The broker's answer to an authorization or rotation request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrokerDecision {
    Authorized {
        grant_id: String,
        remaining_micros: u64,
    },
    Denied {
        reason: String,
    },
}

impl BrokerDecision {
    pub fn is_allowed(&self) -> bool {
        matches!(self, BrokerDecision::Authorized { .. })
    }
}

fn denied(reason: impl Into<String>) -> BrokerDecision {
    BrokerDecision::Denied {
        reason: reason.into(),
    }
}

/// Whether `grant_scope` covers `requested`.
fn scope_covers(grant_scope: &str, requested: &str) -> bool {
    requested == grant_scope
        || requested.starts_with(grant_scope.trim_end_matches('/'))
            && requested.len() > grant_scope.len()
            && requested.as_bytes().get(grant_scope.len()) == Some(&b'/')
}

/// Issues and enforces scoped grants.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CredentialBroker {
    grants: Vec<CredentialGrant>,
    next_id: u64,
    rotations: u64,
}

impl CredentialBroker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Issue a grant with a scope, budget and expiry.
    pub fn issue(
        &mut self,
        scope: impl Into<String>,
        budget_micros: u64,
        expires_at_ms: u64,
    ) -> CredentialGrant {
        self.next_id += 1;
        let grant = CredentialGrant {
            grant_id: format!("grant-{}", self.next_id),
            scope: scope.into(),
            budget_micros,
            spent_micros: 0,
            expires_at_ms,
            revoked: false,
            key_id: "key-1".to_string(),
        };
        self.grants.push(grant.clone());
        grant
    }

    pub fn grant(&self, grant_id: &str) -> Option<&CredentialGrant> {
        self.grants.iter().find(|grant| grant.grant_id == grant_id)
    }

    pub fn rotations(&self) -> u64 {
        self.rotations
    }

    /// Authorize spending under a grant. Denies an unknown, revoked, expired,
    /// out-of-scope or over-budget request.
    pub fn authorize(
        &mut self,
        grant_id: &str,
        requested_scope: &str,
        amount_micros: u64,
        now_ms: u64,
    ) -> BrokerDecision {
        let Some(grant) = self
            .grants
            .iter_mut()
            .find(|grant| grant.grant_id == grant_id)
        else {
            return denied("unknown grant");
        };
        if grant.revoked {
            return denied("grant is revoked");
        }
        if now_ms >= grant.expires_at_ms {
            return denied("grant has expired");
        }
        if !scope_covers(&grant.scope, requested_scope) {
            return denied(format!(
                "requested scope {requested_scope} exceeds grant scope {}",
                grant.scope
            ));
        }
        let remaining = grant.remaining_micros();
        if amount_micros > remaining {
            return denied(format!(
                "budget exceeded: requested {amount_micros}, remaining {remaining}"
            ));
        }
        grant.spent_micros += amount_micros;
        BrokerDecision::Authorized {
            grant_id: grant.grant_id.clone(),
            remaining_micros: grant.remaining_micros(),
        }
    }

    /// Rotate the key under a grant. Rotation carries the remaining budget; a
    /// rotation that asks to raise the budget is refused, so key rotation can
    /// never multiply quota.
    pub fn rotate_key(
        &mut self,
        grant_id: &str,
        budget_increase: u64,
        _now_ms: u64,
    ) -> BrokerDecision {
        if self.grants.iter().all(|grant| grant.grant_id != grant_id) {
            return denied("unknown grant");
        }
        if budget_increase > 0 {
            return denied("key rotation cannot raise the budget; issue a new grant");
        }
        self.rotations += 1;
        let next_key = format!("key-{}", self.rotations + 1);
        if let Some(grant) = self
            .grants
            .iter_mut()
            .find(|grant| grant.grant_id == grant_id)
        {
            grant.key_id = next_key;
            return BrokerDecision::Authorized {
                grant_id: grant.grant_id.clone(),
                remaining_micros: grant.remaining_micros(),
            };
        }
        denied("unknown grant")
    }

    /// Revoke a grant immediately; later authorization is denied.
    pub fn revoke(&mut self, grant_id: &str) -> bool {
        if let Some(grant) = self
            .grants
            .iter_mut()
            .find(|grant| grant.grant_id == grant_id)
        {
            grant.revoked = true;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_beyond_scope_or_budget_is_denied() {
        let mut broker = CredentialBroker::new();
        let grant = broker.issue("beta:workspace", 1000, 1000);
        assert!(!broker
            .authorize(&grant.grant_id, "stable:secrets", 10, 0)
            .is_allowed());
        assert!(!broker
            .authorize(&grant.grant_id, "beta:workspace/model", 5000, 0)
            .is_allowed());
        assert!(broker
            .authorize(&grant.grant_id, "beta:workspace/model", 400, 0)
            .is_allowed());
        assert_eq!(
            broker.grant(&grant.grant_id).unwrap().remaining_micros(),
            600
        );
    }

    #[test]
    fn key_rotation_cannot_multiply_quota() {
        let mut broker = CredentialBroker::new();
        let grant = broker.issue("beta:workspace", 1000, 1000);
        assert!(broker.rotate_key(&grant.grant_id, 0, 0).is_allowed());
        assert!(!broker.rotate_key(&grant.grant_id, 1000, 0).is_allowed());
        assert_eq!(broker.grant(&grant.grant_id).unwrap().budget_micros, 1000);
    }

    #[test]
    fn a_revoked_grant_is_denied() {
        let mut broker = CredentialBroker::new();
        let grant = broker.issue("beta:workspace", 1000, 1000);
        broker.revoke(&grant.grant_id);
        assert!(!broker
            .authorize(&grant.grant_id, "beta:workspace", 1, 0)
            .is_allowed());
    }
}
