use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct Entry {
    root_key: String,
    expires: Instant,
}

pub(crate) struct Tickets {
    ttl: Duration,
    max: usize,
    live: Mutex<HashMap<String, Entry>>,
}

impl Tickets {
    pub(crate) fn new(ttl: Duration, max: usize) -> Self {
        Self {
            ttl,
            max: max.max(1),
            live: Mutex::default(),
        }
    }

    /// `None` when the system gives no randomness: better no URL than a guessable one.
    pub(crate) fn issue(&self, root_key: &str) -> Option<(String, u64)> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).ok()?;
        let ticket: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let now = Instant::now();
        let mut live = self.live();
        live.retain(|_, entry| entry.expires > now);
        while live.len() >= self.max {
            let oldest = live
                .iter()
                .min_by_key(|(_, entry)| entry.expires)
                .map(|(ticket, _)| ticket.clone())?;
            live.remove(&oldest);
        }
        let entry = Entry {
            root_key: root_key.to_owned(),
            expires: now + self.ttl,
        };
        live.insert(ticket.clone(), entry);
        let since_epoch = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let expires_ms = u64::try_from((since_epoch + self.ttl).as_millis()).unwrap_or(u64::MAX);
        Some((ticket, expires_ms))
    }

    /// The root of a live ticket, which this use keeps alive longer.
    pub(crate) fn redeem(&self, ticket: &str) -> Option<String> {
        let now = Instant::now();
        let mut live = self.live();
        let entry = live.get_mut(ticket).filter(|entry| entry.expires > now)?;
        entry.expires = now + self.ttl;
        Some(entry.root_key.clone())
    }

    pub(crate) fn revoke(&self, ticket: &str) {
        self.live().remove(ticket);
    }

    pub(crate) fn clear(&self) {
        self.live().clear();
    }

    fn live(&self) -> MutexGuard<'_, HashMap<String, Entry>> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
