//! Single interaction lease and emergency takeover (WA05.P4, FX05-W2).
//!
//! Mouse/keyboard control is exclusive: exactly one worker holds the
//! interaction lease at a time, so two automations can never interleave input.
//! Every grant carries a monotonically increasing fencing token; a request
//! presented with a superseded token is rejected, which makes a stale holder
//! harmless even across process boundaries. When the user grabs the
//! mouse/keyboard an emergency takeover revokes the active lease immediately,
//! advances the fencing token and permanently blocks the revoked holder so
//! automation aborts instead of fighting the user.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use wind_kernel::Timestamp;

use crate::bridge::BridgeError;

/// A single-flight grant of exclusive mouse/keyboard control to one worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteractionLease {
    /// Stable id of the lease grant (`lease_<fencing_token>`).
    pub lease_id: String,
    /// The worker that currently owns exclusive input control.
    pub holder_id: String,
    /// Monotonically increasing token; a stale holder cannot submit actions
    /// once this value has advanced.
    pub fencing_token: u64,
    /// When the grant was issued.
    pub acquired_at: Timestamp,
    /// When the grant stops being valid.
    pub expires_at: Timestamp,
}

impl InteractionLease {
    /// A lease is invalid once the clock reaches `expires_at`.
    pub fn is_expired(&self, now: Timestamp) -> bool {
        now >= self.expires_at
    }
}

/// Why an acquisition, verification or release was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LeaseError {
    #[error("the interaction lease is already held by {held_by:?}")]
    AlreadyHeld { held_by: String },
    #[error("the interaction lease expired at {expired_at}")]
    Expired { expired_at: Timestamp },
    #[error("stale fencing token: presented {presented}, current {current}")]
    StaleToken { presented: u64, current: u64 },
    #[error("the user took over mouse/keyboard input; the lease was revoked")]
    EmergencyTakeover,
}

impl From<LeaseError> for BridgeError {
    fn from(error: LeaseError) -> Self {
        match error {
            // An emergency takeover maps onto the bridge's user-takeover state:
            // automated input must abort and wait for the user.
            LeaseError::EmergencyTakeover => BridgeError::UserTakeover,
            LeaseError::Expired { expired_at } => BridgeError::StaleTarget {
                reason: format!("interaction lease expired at {expired_at}"),
            },
            LeaseError::StaleToken { presented, current } => BridgeError::StaleTarget {
                reason: format!("stale interaction lease token {presented} (current {current})"),
            },
            LeaseError::AlreadyHeld { held_by } => BridgeError::StaleTarget {
                reason: format!("interaction lease is already held by {held_by:?}"),
            },
        }
    }
}

/// Owns the single interaction lease: acquisition is single-flight, every
/// effect is verified against expiry and the fencing token, and an emergency
/// takeover revokes the holder atomically.
#[derive(Debug, Clone)]
pub struct SingleInteractionLeaseManager {
    next_fencing_token: u64,
    active: Option<InteractionLease>,
    /// The token revoked by the most recent emergency takeover; verification
    /// against it fails closed with `LeaseError::EmergencyTakeover` forever so
    /// the pre-takeover holder can never resume.
    revoked_token: Option<u64>,
}

impl Default for SingleInteractionLeaseManager {
    fn default() -> Self {
        Self::new()
    }
}

impl SingleInteractionLeaseManager {
    pub fn new() -> Self {
        Self {
            next_fencing_token: 1,
            active: None,
            revoked_token: None,
        }
    }

    /// Acquire the exclusive interaction lease for `holder_id` for
    /// `ttl_seconds`. An expired lease does not block reacquisition, but a live
    /// lease is strictly single-flight: any other worker is rejected with
    /// `LeaseError::AlreadyHeld`.
    pub fn acquire(
        &mut self,
        holder_id: impl Into<String>,
        now: Timestamp,
        ttl_seconds: i64,
    ) -> Result<InteractionLease, LeaseError> {
        if let Some(active) = &self.active {
            if !active.is_expired(now) {
                return Err(LeaseError::AlreadyHeld {
                    held_by: active.holder_id.clone(),
                });
            }
        }
        let expires_at = now
            .plus_seconds(ttl_seconds)
            .ok_or(LeaseError::Expired { expired_at: now })?;
        let fencing_token = self.next_fencing_token;
        self.next_fencing_token += 1;
        let lease = InteractionLease {
            lease_id: format!("lease_{fencing_token}"),
            holder_id: holder_id.into(),
            fencing_token,
            acquired_at: now,
            expires_at,
        };
        self.active = Some(lease.clone());
        Ok(lease)
    }

    /// Verify that `lease` may still submit an action at `now`. Rejected if the
    /// lease was revoked by an emergency takeover, superseded by a newer token,
    /// or has expired.
    pub fn verify(&self, lease: &InteractionLease, now: Timestamp) -> Result<(), LeaseError> {
        if self.revoked_token == Some(lease.fencing_token) {
            return Err(LeaseError::EmergencyTakeover);
        }
        let Some(active) = &self.active else {
            return Err(LeaseError::StaleToken {
                presented: lease.fencing_token,
                current: self.next_fencing_token,
            });
        };
        if active.fencing_token != lease.fencing_token
            || active.lease_id != lease.lease_id
            || active.holder_id != lease.holder_id
        {
            return Err(LeaseError::StaleToken {
                presented: lease.fencing_token,
                current: active.fencing_token,
            });
        }
        if active.is_expired(now) {
            return Err(LeaseError::Expired {
                expired_at: active.expires_at,
            });
        }
        Ok(())
    }

    /// Release a lease the caller still holds. A superseded lease is refused as
    /// stale so it can never release the current holder's grant.
    pub fn release(&mut self, lease: &InteractionLease) -> Result<(), LeaseError> {
        match &self.active {
            Some(active)
                if active.lease_id == lease.lease_id
                    && active.fencing_token == lease.fencing_token =>
            {
                self.active = None;
                Ok(())
            }
            Some(active) => Err(LeaseError::StaleToken {
                presented: lease.fencing_token,
                current: active.fencing_token,
            }),
            None => Err(LeaseError::StaleToken {
                presented: lease.fencing_token,
                current: self.next_fencing_token,
            }),
        }
    }

    /// Emergency takeover (user hotkey/input): revoke any active lease
    /// immediately, advance the fencing token so the next acquisition gets a
    /// fresh one, and return the lease that was revoked.
    pub fn emergency_takeover(&mut self) -> Option<InteractionLease> {
        let revoked = self.active.take()?;
        self.revoked_token = Some(revoked.fencing_token);
        self.next_fencing_token = self.next_fencing_token.max(revoked.fencing_token + 1);
        Some(revoked)
    }

    /// The lease currently holding exclusive input, if any.
    pub fn active_lease(&self) -> Option<&InteractionLease> {
        self.active.as_ref()
    }

    /// The token that will be issued by the next successful acquisition.
    pub fn next_fencing_token(&self) -> u64 {
        self.next_fencing_token
    }

    /// The token revoked by the most recent emergency takeover, if any.
    pub fn last_takeover_token(&self) -> Option<u64> {
        self.revoked_token
    }

    /// True while no worker holds the lease following an emergency takeover.
    pub fn takeover_active(&self) -> bool {
        self.active.is_none() && self.revoked_token.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: i64) -> Timestamp {
        Timestamp::from_unix_seconds(seconds).expect("valid timestamp")
    }

    #[test]
    fn a_lease_round_trips_through_serde() {
        let lease = InteractionLease {
            lease_id: "lease_1".to_string(),
            holder_id: "worker-a".to_string(),
            fencing_token: 1,
            acquired_at: at(1_800_000_000),
            expires_at: at(1_800_000_060),
        };
        let encoded = serde_json::to_string(&lease).unwrap();
        let decoded: InteractionLease = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, lease);
    }

    #[test]
    fn an_emergency_takeover_maps_onto_user_takeover() {
        assert_eq!(
            BridgeError::from(LeaseError::EmergencyTakeover),
            BridgeError::UserTakeover
        );
    }
}
