//! Production ID source: time-ordered, collision-resistant IDs built from
//! millisecond time + process id + a process-wide counter. IDs are opaque per
//! `docs/contracts/identifiers.md`; the format is not authority.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use wind_contracts::{IdKind, IdSource};

#[derive(Debug, Default)]
pub struct SystemIdSource {
    counter: AtomicU64,
}

impl SystemIdSource {
    pub fn new() -> Self {
        Self {
            counter: AtomicU64::new(0),
        }
    }

    fn next_body(&self) -> String {
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let counter = self.counter.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id() as u64;
        format!("{millis:013x}{pid:06x}{counter:06x}")
    }
}

impl IdSource for SystemIdSource {
    fn next_id(&self, kind: IdKind) -> String {
        format!("{}{}", kind.prefix(), self.next_body())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_contracts::IdSource;
    use wind_domain::{CommandId, EventId, SessionId};

    #[test]
    fn generated_ids_are_canonical_and_unique() {
        let source = SystemIdSource::new();
        let first = SessionId::new(source.next_id(IdKind::Session)).unwrap();
        let second = SessionId::new(source.next_id(IdKind::Session)).unwrap();
        assert_ne!(first, second);
        assert!(CommandId::new(source.next_id(IdKind::Command)).is_ok());
        assert!(EventId::new(source.next_id(IdKind::Event)).is_ok());
    }
}
