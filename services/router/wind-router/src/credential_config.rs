//! Credential-pool configuration vocabulary (P02 item 6).

use crate::quota_scope::{QuotaScope, QuotaScopeError};

/// One pooled credential. `secret_ref` is a reference (`env://NAME`,
/// `secret://name` or a bare name); the value is resolved elsewhere and is never
/// stored here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialConfig {
    /// Stable identifier used in events, attempts and logs (for example
    /// `cred_kira_01`).
    pub credential_id: String,
    /// Environment variable name or secret reference (never the secret value).
    pub secret_ref: String,
    /// `kira`, `google`, `openrouter`, `scripted`, ...
    pub provider_id: String,
    /// Shared quota scope. Keys in one group receive a common cooldown; distinct
    /// groups are independent (`kira:shared`, `gcp:project_a`, ...).
    pub quota_group: String,
    /// Lower number = higher priority.
    pub priority: u32,
    /// Maximum concurrent requests that may hold this key.
    pub concurrency_limit: u32,
    /// Model allow-list. Empty means "every model"; entries support `*`/`?`
    /// globs (for example `gpt-*`).
    pub allowed_models: Vec<String>,
    pub enabled: bool,
}

impl CredentialConfig {
    /// Convenience constructor for the common case (enabled, single limit).
    pub fn new(
        credential_id: impl Into<String>,
        secret_ref: impl Into<String>,
        provider_id: impl Into<String>,
        quota_group: impl Into<String>,
    ) -> Self {
        Self {
            credential_id: credential_id.into(),
            secret_ref: secret_ref.into(),
            provider_id: provider_id.into(),
            quota_group: quota_group.into(),
            priority: 0,
            concurrency_limit: 1,
            allowed_models: Vec::new(),
            enabled: true,
        }
    }

    pub fn with_priority(mut self, priority: u32) -> Self {
        self.priority = priority;
        self
    }

    pub fn with_concurrency_limit(mut self, limit: u32) -> Self {
        self.concurrency_limit = limit;
        self
    }

    pub fn with_allowed_models(
        mut self,
        models: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.allowed_models = models.into_iter().map(Into::into).collect();
        self
    }

    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// The explicit quota scope of this credential. The pool keys limiter
    /// state by the canonical scope, so parse failures are configuration
    /// errors, not a silent single-key default.
    pub fn quota_scope(&self) -> Result<QuotaScope, QuotaScopeError> {
        QuotaScope::parse(&self.quota_group)
    }
}

/// Cooldown / lease / quarantine knobs. One policy per pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuotaPolicy {
    /// Cooldown after a rate limit that carries no `Retry-After` hint.
    pub default_rate_limit_cooldown_ms: u64,
    /// Upper bound applied to a provider `Retry-After` hint.
    pub max_rate_limit_cooldown_ms: u64,
    /// How long an auth-failed key stays quarantined; `0` means "until cleared".
    pub auth_quarantine_ms: u64,
    /// Lifetime of a half-open probe lease. A crashed probe is auto-revoked
    /// after this timeout.
    pub probe_lease_ms: u64,
}

impl Default for QuotaPolicy {
    fn default() -> Self {
        Self {
            default_rate_limit_cooldown_ms: 30_000,
            max_rate_limit_cooldown_ms: 300_000,
            auth_quarantine_ms: 300_000,
            probe_lease_ms: 30_000,
        }
    }
}

