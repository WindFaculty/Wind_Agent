//! Retention and cleanup (DES-G3-045).
//!
//! Session logs are kept until the user deletes them. CAS objects are removed
//! oldest-first once they are older than `max_age_days` or the profile exceeds
//! `max_bytes`; objects pinned by unreviewed ChangeSets are never removed.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::time::{Duration, SystemTime};

use windagent_types::SessionId;

use crate::Result;

/// DES-G3-045: pre-images are kept for 30 days.
pub const DEFAULT_MAX_AGE_DAYS: u32 = 30;
/// DES-G3-045: at most 2 GiB of CAS objects per profile.
pub const DEFAULT_MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
use crate::index::IndexWriter;
use windagent_disk::ObjectStore;
use windagent_disk::Sha256Hex;

/// Outcome of one garbage-collection pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GcReport {
    pub removed: Vec<Sha256Hex>,
    pub removed_bytes: u64,
    pub remaining_objects: usize,
    pub remaining_bytes: u64,
}

/// Removes unpinned objects until both the age and size limits hold.
///
/// DES-G3-045 defaults are [`DEFAULT_MAX_AGE_DAYS`] and [`DEFAULT_MAX_BYTES`].
pub fn gc(
    store: &ObjectStore,
    pinned: &HashSet<Sha256Hex>,
    max_age_days: u32,
    max_bytes: u64,
) -> Result<GcReport> {
    let max_age = Duration::from_secs(u64::from(max_age_days) * 86_400);
    let now = SystemTime::now();
    let mut objects = store.list_objects()?;
    objects.sort_by(|left, right| {
        left.modified
            .cmp(&right.modified)
            .then_with(|| left.hash.cmp(&right.hash))
    });

    let mut report = GcReport::default();
    let mut remaining_bytes: u64 = objects.iter().map(|object| object.len).sum();
    for object in &objects {
        let too_old = now.duration_since(object.modified).unwrap_or_default() > max_age;
        let over_budget = remaining_bytes > max_bytes;
        if (too_old || over_budget) && !pinned.contains(&object.hash) {
            if store.remove(&object.hash)? {
                remaining_bytes = remaining_bytes.saturating_sub(object.len);
                report.removed_bytes += object.len;
                report.removed.push(object.hash.clone());
            }
        } else {
            report.remaining_objects += 1;
            report.remaining_bytes += object.len;
        }
    }
    Ok(report)
}

/// Deletes a session's index rows and its JSONL log. Unreferenced CAS objects
/// are left for [`gc`].
pub fn delete_session(writer: &IndexWriter, session_id: &SessionId) -> Result<bool> {
    let Some(log_path) = writer.delete_session(session_id)? else {
        return Ok(false);
    };
    match fs::remove_file(&log_path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error.into()),
    }
}
