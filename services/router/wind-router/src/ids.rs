//! Deterministic-enough ID source for the standalone router service.
//!
//! The composition root normally injects a time-ordered generator; the
//! standalone binary and the router contract tests use this monotonic counter
//! so no extra dependency is required.

use std::sync::atomic::{AtomicU64, Ordering};

use wind_kernel::{IdKind, IdSource};

/// Monotonic ID source: `<prefix><n>` (for example `tl_1`, `evt_7`).
#[derive(Debug, Default)]
pub struct RouterIdSource {
    counter: AtomicU64,
}

impl RouterIdSource {
    pub fn new() -> Self {
        Self::default()
    }
}

impl IdSource for RouterIdSource {
    fn next_id(&self, kind: IdKind) -> String {
        let next = self.counter.fetch_add(1, Ordering::SeqCst) + 1;
        format!("{}{next}", kind.prefix())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_prefixed() {
        let ids = RouterIdSource::new();
        let first = ids.next_id(IdKind::ToolCall);
        let second = ids.next_id(IdKind::ToolCall);
        assert!(first.starts_with("tl_"));
        assert!(second.starts_with("tl_"));
        assert_ne!(first, second);
    }
}
