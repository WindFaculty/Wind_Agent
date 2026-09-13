//! Cooperative cancellation primitives; moved to the kernel at P02.
//!
//! `CancelToken` is used by the model gateway, the provider transports and the
//! agent runtime. The kernel owns the primitive only; provider-specific error
//! mapping stays in the owning capability.

use crate::error::{ErrorCode, RuntimeError};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// Capability-neutral reason for cooperative cancellation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CancellationReason {
    Requested,
    DeadlineExceeded,
    RuntimeShutdown,
}

#[derive(Debug, Default)]
struct CancelInner {
    cancelled: AtomicBool,
    waiters: Mutex<()>,
    signal: Condvar,
}

/// Cooperative cancellation. Cloneable and safe to share across the gateway,
/// the provider transport and a timer/cancel thread.
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    inner: Arc<CancelInner>,
}

/// Core V2 contract name. `CancelToken` remains available for compatibility.
pub type CancellationToken = CancelToken;

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.inner.cancelled.store(true, Ordering::SeqCst);
        let _guard = self.inner.waiters.lock();
        self.inner.signal.notify_all();
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::SeqCst)
    }

    /// Returns `Err(RuntimeError { code: Cancelled, .. })` when cancellation is
    /// pending. Callers map this into their own capability error type.
    pub fn check(&self) -> Result<(), RuntimeError> {
        if self.is_cancelled() {
            Err(RuntimeError::new(
                ErrorCode::Cancelled,
                "request was cancelled",
                "",
            ))
        } else {
            Ok(())
        }
    }

    /// Block until cancelled or the timeout expires. Returns `true` when
    /// cancellation was observed.
    pub fn wait_timeout(&self, timeout: Duration) -> bool {
        if self.is_cancelled() {
            return true;
        }
        let guard = match self.inner.waiters.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let (guard, _) = self
            .inner
            .signal
            .wait_timeout(guard, timeout)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        drop(guard);
        self.is_cancelled()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_token_observes_cancellation() {
        let token = CancelToken::new();
        assert!(token.check().is_ok());
        token.cancel();
        assert!(token.is_cancelled());
        assert_eq!(token.check().unwrap_err().code, ErrorCode::Cancelled);
        let clone = token.clone();
        assert!(clone.wait_timeout(Duration::from_millis(0)));
    }

    #[test]
    fn cancellation_reason_roundtrips() {
        let raw = serde_json::to_string(&CancellationReason::DeadlineExceeded).unwrap();
        assert_eq!(raw, "\"deadline_exceeded\"");
        assert_eq!(
            serde_json::from_str::<CancellationReason>(&raw).unwrap(),
            CancellationReason::DeadlineExceeded
        );
        let _: CancellationToken = CancelToken::new();
    }
}
