//! Resource leases, acquisition order and deadlock detection (WA04.P3.T2/T3).
//!
//! The arbiter grants a *set* of resources all-or-nothing and always inspects
//! the requests in canonical key order, so two workers that need the same pair
//! can never acquire them in opposite orders. A blocked request records a
//! wait-for edge; a cycle is reported as a deadlock instead of waiting forever.

use super::identity::ResourceKey;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

wind_kernel::string_enum!(
    /// Whether a lease allows other holders on the same resource.
    ResourceScope {
        Shared => "SHARED",
        Exclusive => "EXCLUSIVE",
    }
);

wind_kernel::string_enum!(
    /// Resource lease lifecycle.
    LeaseHoldState {
        Active => "ACTIVE",
        Released => "RELEASED",
        Revoked => "REVOKED",
        Expired => "EXPIRED",
    }
);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceLease {
    pub lease_id: String,
    pub key: ResourceKey,
    pub holder: String,
    pub scope: ResourceScope,
    pub generation: u64,
    pub fencing_token: u64,
    pub expires_at_ms: u64,
    pub state: LeaseHoldState,
}

/// One resource a holder needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseRequest {
    pub key: ResourceKey,
    pub scope: ResourceScope,
}

impl LeaseRequest {
    pub fn exclusive(key: ResourceKey) -> Self {
        Self {
            key,
            scope: ResourceScope::Exclusive,
        }
    }

    pub fn shared(key: ResourceKey) -> Self {
        Self {
            key,
            scope: ResourceScope::Shared,
        }
    }
}

/// Outcome of a successful acquisition: the caller keeps the fencing token and
/// presents it to the security grant check before an effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseGrant {
    pub lease_id: String,
    pub key: ResourceKey,
    pub fencing_token: u64,
    pub generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResourceConflict {
    HeldBy {
        key: ResourceKey,
        holder: String,
    },
    Deadlock {
        holder: String,
        cycle: Vec<String>,
    },
    Timeout {
        key: ResourceKey,
    },
    /// Requested a resource that does not exist in this arbiter's device set.
    UnknownResource(ResourceKey),
}

impl fmt::Display for ResourceConflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ResourceConflict::HeldBy { key, holder } => {
                write!(f, "resource {key} is held by {holder}")
            }
            ResourceConflict::Deadlock { holder, cycle } => {
                write!(f, "deadlock for {holder}: {}", cycle.join(" -> "))
            }
            ResourceConflict::Timeout { key } => write!(f, "timed out waiting for {key}"),
            ResourceConflict::UnknownResource(key) => write!(f, "unknown resource {key}"),
        }
    }
}

impl std::error::Error for ResourceConflict {}

/// In-memory resource arbiter. Persistence of leases is a port; the ordering
/// and deadlock rules live here.
#[derive(Debug, Default, Clone)]
pub struct ResourceArbiter {
    leases: BTreeMap<String, ResourceLease>,
    wait_for: BTreeMap<String, BTreeSet<String>>,
    next_token: u64,
}

impl ResourceArbiter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn lease(&self, lease_id: &str) -> Option<&ResourceLease> {
        self.leases.get(lease_id)
    }

    pub fn leases_of(&self, holder: &str) -> Vec<&ResourceLease> {
        self.leases
            .values()
            .filter(|lease| lease.holder == holder && lease.state == LeaseHoldState::Active)
            .collect()
    }

    /// Acquire every requested resource or none. `deadline_ms` bounds the wait:
    /// a request that arrives past its deadline is refused instead of held.
    pub fn acquire(
        &mut self,
        holder: &str,
        mut requests: Vec<LeaseRequest>,
        now_ms: u64,
        ttl_ms: u64,
        deadline_ms: Option<u64>,
    ) -> Result<Vec<LeaseGrant>, ResourceConflict> {
        requests.sort_by(|a, b| a.key.cmp(&b.key));
        requests.dedup_by(|a, b| a.key == b.key);

        if let Some(deadline) = deadline_ms {
            if now_ms >= deadline {
                let key = requests
                    .first()
                    .map(|request| request.key.clone())
                    .unwrap_or_else(|| {
                        super::identity::canonicalize(
                            super::identity::ResourceKind::Disk,
                            "unknown",
                        )
                        .expect("literal resource key")
                    });
                return Err(ResourceConflict::Timeout { key });
            }
        }

        let mut blockers: BTreeSet<String> = BTreeSet::new();
        for request in &requests {
            for lease in self.leases.values() {
                if lease.state != LeaseHoldState::Active || lease.key != request.key {
                    continue;
                }
                if lease.holder == holder {
                    continue;
                }
                let exclusive_conflict = request.scope == ResourceScope::Exclusive
                    || lease.scope == ResourceScope::Exclusive;
                if exclusive_conflict {
                    blockers.insert(lease.holder.clone());
                }
            }
        }

        if !blockers.is_empty() {
            self.wait_for.insert(holder.to_string(), blockers.clone());
            if let Some(cycle) = self.detect_cycle(holder) {
                self.wait_for.remove(holder);
                return Err(ResourceConflict::Deadlock {
                    holder: holder.to_string(),
                    cycle,
                });
            }
            let (key, other) = self
                .first_conflict(holder, &requests)
                .unwrap_or_else(|| (requests[0].key.clone(), String::new()));
            // Keep the wait-for edge so a later request from the blocker can
            // complete the cycle and be reported as a deadlock.
            return Err(ResourceConflict::HeldBy { key, holder: other });
        }

        let mut grants = Vec::new();
        for request in requests {
            self.next_token += 1;
            let token = self.next_token;
            let lease_id = format!("lse_{token}");
            let lease = ResourceLease {
                lease_id: lease_id.clone(),
                key: request.key.clone(),
                holder: holder.to_string(),
                scope: request.scope,
                generation: token,
                fencing_token: token,
                expires_at_ms: now_ms.saturating_add(ttl_ms),
                state: LeaseHoldState::Active,
            };
            self.leases.insert(lease_id.clone(), lease);
            grants.push(LeaseGrant {
                lease_id,
                key: request.key,
                fencing_token: token,
                generation: token,
            });
        }
        self.wait_for.remove(holder);
        Ok(grants)
    }

    pub fn release(&mut self, lease_id: &str) -> bool {
        match self.leases.get_mut(lease_id) {
            Some(lease) if lease.state == LeaseHoldState::Active => {
                lease.state = LeaseHoldState::Released;
                true
            }
            _ => false,
        }
    }

    /// Revoke a lease. Revocation releases the arbiter's claim; it does **not**
    /// prove that an external process using the resource has stopped.
    pub fn revoke(&mut self, lease_id: &str) -> bool {
        match self.leases.get_mut(lease_id) {
            Some(lease) if lease.state == LeaseHoldState::Active => {
                lease.state = LeaseHoldState::Revoked;
                true
            }
            _ => false,
        }
    }

    pub fn expire_due(&mut self, now_ms: u64) -> Vec<String> {
        let mut expired = Vec::new();
        for lease in self.leases.values_mut() {
            if lease.state == LeaseHoldState::Active && now_ms >= lease.expires_at_ms {
                lease.state = LeaseHoldState::Expired;
                expired.push(lease.lease_id.clone());
            }
        }
        expired
    }

    /// Revalidate a fencing token before an effect; any non-active lease makes
    /// the token invalid.
    pub fn revalidate(&self, fencing_token: u64) -> bool {
        self.leases.values().any(|lease| {
            lease.fencing_token == fencing_token && lease.state == LeaseHoldState::Active
        })
    }

    fn first_conflict(
        &self,
        holder: &str,
        requests: &[LeaseRequest],
    ) -> Option<(ResourceKey, String)> {
        for request in requests {
            for lease in self.leases.values() {
                if lease.state != LeaseHoldState::Active
                    || lease.key != request.key
                    || lease.holder == holder
                {
                    continue;
                }
                if request.scope == ResourceScope::Exclusive
                    || lease.scope == ResourceScope::Exclusive
                {
                    return Some((request.key.clone(), lease.holder.clone()));
                }
            }
        }
        None
    }

    fn detect_cycle(&self, start: &str) -> Option<Vec<String>> {
        let mut path = Vec::new();
        let mut visiting = BTreeSet::new();
        if self.walk(start, start, &mut path, &mut visiting) {
            path.push(start.to_string());
            Some(path)
        } else {
            None
        }
    }

    fn walk(
        &self,
        start: &str,
        node: &str,
        path: &mut Vec<String>,
        visiting: &mut BTreeSet<String>,
    ) -> bool {
        if !visiting.insert(node.to_string()) {
            return node == start;
        }
        path.push(node.to_string());
        if let Some(waits) = self.wait_for.get(node) {
            for next in waits {
                if self.walk(start, next, path, visiting) {
                    return true;
                }
            }
        }
        visiting.remove(node);
        path.pop();
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resources::identity::{canonicalize, ResourceKind};

    fn key(kind: ResourceKind, raw: &str) -> ResourceKey {
        canonicalize(kind, raw).unwrap()
    }

    #[test]
    fn two_writers_on_one_editor_are_serialized() {
        let mut arbiter = ResourceArbiter::new();
        let editor = key(ResourceKind::Editor, "c:/repo/src");
        let first = arbiter
            .acquire(
                "w1",
                vec![LeaseRequest::exclusive(editor.clone())],
                0,
                1000,
                None,
            )
            .unwrap();
        assert_eq!(first.len(), 1);
        let conflict = arbiter
            .acquire(
                "w2",
                vec![LeaseRequest::exclusive(editor.clone())],
                0,
                1000,
                None,
            )
            .unwrap_err();
        assert!(matches!(conflict, ResourceConflict::HeldBy { .. }));

        arbiter.release(&first[0].lease_id);
        assert!(arbiter
            .acquire("w2", vec![LeaseRequest::exclusive(editor)], 0, 1000, None)
            .is_ok());
    }

    #[test]
    fn opposite_acquisition_orders_are_granted_in_canonical_order() {
        let mut arbiter = ResourceArbiter::new();
        let a = key(ResourceKind::Project, "c:/a");
        let b = key(ResourceKind::Project, "c:/b");
        let grants = arbiter
            .acquire(
                "w1",
                vec![
                    LeaseRequest::exclusive(b.clone()),
                    LeaseRequest::exclusive(a.clone()),
                ],
                0,
                1000,
                None,
            )
            .unwrap();
        let keys: Vec<&ResourceKey> = grants.iter().map(|grant| &grant.key).collect();
        assert_eq!(keys, vec![&a, &b], "requests are sorted before granting");
    }

    #[test]
    fn a_wait_for_cycle_is_reported_as_deadlock() {
        let mut arbiter = ResourceArbiter::new();
        let a = key(ResourceKind::Project, "c:/a");
        let b = key(ResourceKind::Project, "c:/b");
        arbiter
            .acquire(
                "w1",
                vec![LeaseRequest::exclusive(a.clone())],
                0,
                1000,
                None,
            )
            .unwrap();
        arbiter
            .acquire(
                "w2",
                vec![LeaseRequest::exclusive(b.clone())],
                0,
                1000,
                None,
            )
            .unwrap();
        // w1 waits on b (held by w2)
        assert!(matches!(
            arbiter
                .acquire("w1", vec![LeaseRequest::exclusive(b)], 0, 1000, None)
                .unwrap_err(),
            ResourceConflict::HeldBy { .. }
        ));
        // w2 then waits on a (held by w1) -> cycle
        let conflict = arbiter
            .acquire("w2", vec![LeaseRequest::exclusive(a)], 0, 1000, None)
            .unwrap_err();
        assert!(matches!(conflict, ResourceConflict::Deadlock { .. }));
    }

    #[test]
    fn an_expired_deadline_does_not_hold_a_resource_forever() {
        let mut arbiter = ResourceArbiter::new();
        let gpu = key(ResourceKind::Gpu, "gpu0");
        let conflict = arbiter
            .acquire(
                "w1",
                vec![LeaseRequest::exclusive(gpu)],
                500,
                1000,
                Some(100),
            )
            .unwrap_err();
        assert!(matches!(conflict, ResourceConflict::Timeout { .. }));
    }

    #[test]
    fn revocation_invalidates_the_fencing_token() {
        let mut arbiter = ResourceArbiter::new();
        let disk = key(ResourceKind::Disk, "c:");
        let grants = arbiter
            .acquire("w1", vec![LeaseRequest::exclusive(disk)], 0, 1000, None)
            .unwrap();
        assert!(arbiter.revalidate(grants[0].fencing_token));
        arbiter.revoke(&grants[0].lease_id);
        assert!(!arbiter.revalidate(grants[0].fencing_token));
    }
}
