//! Bounded credential audit history (Phase 4 H7).
//!
//! The pool keeps the most recent [`AUDIT_CAPACITY`] events and nothing
//! dispatches on them, so the cap cannot change a routing decision — it only
//! bounds a log that used to grow for the life of the process with no reader to
//! trim it (an OOM weeks into a busy deployment).
//!
//! A diagnostic reader wants the *recent* history of a credential — "what just
//! happened to this key" — which is the cooldown episode (rate limit ->
//! recovery -> re-selection): a handful of rows, not a day's worth.
//!
//! Security: an event carries `credential_id`, `quota_group` and `provider_id`
//! only. A `secret_ref` or a resolved credential must never be recorded here.

use std::collections::VecDeque;

use wind_model::domain::Timestamp;

/// What a credential did, as recorded in the ring. Never a secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialAction {
    Selected,
    ProbeSelected,
    RateLimited,
    AuthQuarantined,
    Recovered,
}

impl CredentialAction {
    pub const fn as_str(self) -> &'static str {
        match self {
            CredentialAction::Selected => "selected",
            CredentialAction::ProbeSelected => "probe_selected",
            CredentialAction::RateLimited => "rate_limited",
            CredentialAction::AuthQuarantined => "auth_quarantined",
            CredentialAction::Recovered => "recovered",
        }
    }
}

/// One append-only audit row. Contains only safe identifiers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialAuditEvent {
    pub credential_id: String,
    pub quota_group: String,
    pub provider_id: String,
    pub action: CredentialAction,
    pub at_utc: Timestamp,
}

/// Most recent events held in memory.
///
/// ponytail: 4096 rows, ~0.7 MB, a few dozen per credential on a realistic pool
/// — the ceiling is that a pool of hundreds of keys can push one key's oldest
/// evidence out. Raise it when diagnosis needs more than minutes of history, and
/// swap in a per-`credential_id` ring when the answer has to be "everything
/// since the key was added".
pub const AUDIT_CAPACITY: usize = 4096;

/// Bounded audit history; `dropped` makes a truncated history visible.
#[derive(Debug, Default)]
pub struct AuditLog {
    events: VecDeque<CredentialAuditEvent>,
    dropped: u64,
}

impl AuditLog {
    pub fn push(&mut self, event: CredentialAuditEvent) {
        if self.events.len() == AUDIT_CAPACITY {
            self.events.pop_front();
            self.dropped = self.dropped.saturating_add(1);
        }
        self.events.push_back(event);
    }

    /// The retained events, oldest first.
    pub fn events(&self) -> impl Iterator<Item = &CredentialAuditEvent> {
        self.events.iter()
    }

    /// Events the ring discarded: non-zero means the history is truncated.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }
}
