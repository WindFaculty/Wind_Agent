//! Why a model call failed, as callers of the gateway see it.

use windagent_types::SafeU64;

/// The class of a failed call. The wire error codes are derived from it at the
/// edge; the gateway itself knows nothing about them.
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum CallFailure {
    ProviderAuth,
    ProviderRateLimited { retry_after_s: SafeU64 },
    ProviderOverloaded,
    ProviderError { status: SafeU64 },
    Timeout,
    Cancelled,
}

impl CallFailure {
    /// Stable name kept in the usage ledger and in session logs.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::ProviderAuth => "provider_auth",
            Self::ProviderRateLimited { .. } => "provider_rate_limited",
            Self::ProviderOverloaded => "provider_overloaded",
            Self::ProviderError { .. } => "provider_error",
            Self::Timeout => "timeout",
            Self::Cancelled => "cancelled",
        }
    }
}
