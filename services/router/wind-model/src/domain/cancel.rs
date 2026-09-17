//! Cancellation bridge (P02 → P05).
//!
//! The synchronization primitive is owned by `wind-kernel`; this wrapper keeps
//! the model protocol's `check()` ergonomics returning a [`ProviderError`].

use super::error::{ProviderError, ProviderErrorKind};
use std::time::Duration;

/// Compatibility bridge preserving the pre-P02 `ProviderError` return type of
/// `check()`. The synchronization primitive itself is owned by `wind-kernel`.
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    inner: wind_kernel::CancellationToken,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.inner.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.is_cancelled()
    }

    pub fn check(&self) -> Result<(), ProviderError> {
        self.inner
            .check()
            .map_err(|_| ProviderError::new(ProviderErrorKind::Cancelled, "request was cancelled"))
    }

    pub fn wait_timeout(&self, timeout: Duration) -> bool {
        self.inner.wait_timeout(timeout)
    }

    /// The kernel primitive behind this protocol wrapper. Platform/adapter
    /// boundaries (P06: managed process execution) take the kernel token, not
    /// a protocol error mapping.
    pub fn as_kernel(&self) -> &wind_kernel::CancelToken {
        &self.inner
    }
}
