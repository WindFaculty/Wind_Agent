//! Small shared helpers.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use windagent_protocol::v3::ChangeSetId;

static CHANGESET_COUNTER: AtomicU64 = AtomicU64::new(0);

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut text = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(text, "{byte:02x}");
    }
    text
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

pub(crate) fn new_changeset_id() -> ChangeSetId {
    let counter = CHANGESET_COUNTER.fetch_add(1, Ordering::Relaxed);
    ChangeSetId::from(format!(
        "{:x}-{:x}-{counter:x}",
        now_ms(),
        std::process::id()
    ))
}

pub(crate) fn first16(hash: &str) -> String {
    hash.chars().take(16).collect()
}
