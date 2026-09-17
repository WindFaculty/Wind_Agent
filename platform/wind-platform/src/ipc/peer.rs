//! Peer identity and authorization for the control channel (WA03.P1.T1).
//!
//! Two independent barriers protect the control pipe:
//!
//! 1. the named pipe is created with a DACL that only grants the current user
//!    (plus `SYSTEM`), so the operating system rejects any other account before
//!    a single byte is read;
//! 2. the host records the client process id via `GetNamedPipeClientProcessId`
//!    and applies [`PeerPolicy`] on top, failing closed when identity cannot be
//!    established.
//!
//! [`PeerPolicy`] is data, not FFI, so its deny rules are unit-testable without
//! a second user account.

use std::collections::BTreeSet;

/// Identity the OS reports for the connected client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerIdentity {
    pub pid: u32,
}

impl PeerIdentity {
    pub fn new(pid: u32) -> Self {
        Self { pid }
    }

    /// Whether the OS could actually attribute the connection to a process.
    pub fn is_attributed(&self) -> bool {
        self.pid != 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PeerError {
    #[error("peer identity is unavailable; connection refused")]
    IdentityUnavailable,
    #[error("peer pid {pid} is not in the allowed set")]
    PidNotAllowed { pid: u32 },
}

/// Fail-closed authorization on top of the OS ACL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerPolicy {
    /// Require the OS to have attributed a real process id.
    require_attributed: bool,
    /// Empty means "any authenticated peer allowed"; otherwise a strict
    /// allowlist.
    allowed_pids: BTreeSet<u32>,
}

impl Default for PeerPolicy {
    fn default() -> Self {
        Self::current_user_only()
    }
}

impl PeerPolicy {
    /// Any peer the OS admits through the current-user DACL is accepted, as
    /// long as its process identity is attributed.
    pub fn current_user_only() -> Self {
        Self {
            require_attributed: true,
            allowed_pids: BTreeSet::new(),
        }
    }

    /// Test/strict policy: only the listed process ids may connect.
    pub fn allow_pids(pids: impl IntoIterator<Item = u32>) -> Self {
        Self {
            require_attributed: true,
            allowed_pids: pids.into_iter().collect(),
        }
    }

    pub fn authorize(&self, peer: &PeerIdentity) -> Result<(), PeerError> {
        if self.require_attributed && !peer.is_attributed() {
            return Err(PeerError::IdentityUnavailable);
        }
        if !self.allowed_pids.is_empty() && !self.allowed_pids.contains(&peer.pid) {
            return Err(PeerError::PidNotAllowed { pid: peer.pid });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unattributed_peer_is_denied() {
        let policy = PeerPolicy::current_user_only();
        assert_eq!(
            policy.authorize(&PeerIdentity::new(0)),
            Err(PeerError::IdentityUnavailable)
        );
        assert!(policy.authorize(&PeerIdentity::new(4242)).is_ok());
    }

    #[test]
    fn allowlist_rejects_unknown_pid() {
        let policy = PeerPolicy::allow_pids([11, 22]);
        assert!(policy.authorize(&PeerIdentity::new(11)).is_ok());
        assert_eq!(
            policy.authorize(&PeerIdentity::new(33)),
            Err(PeerError::PidNotAllowed { pid: 33 })
        );
    }
}
