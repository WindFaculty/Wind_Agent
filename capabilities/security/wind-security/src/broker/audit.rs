//! Append-only, hash-chained audit log (Plan_v1 §PHASE 03.6).
//!
//! Every broker effect appends one record. Each record commits to the previous
//! record's hash, so removing, reordering or editing any entry breaks the chain.
//! The type exposes no update or delete method: the agent has no `audit.write`
//! or `audit.delete` capability by construction.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use wind_kernel::Timestamp;

use crate::broker::sha256_hex;

/// File names of the persisted chain and its independent head anchor.
const AUDIT_LOG_FILE: &str = "audit.log";
const AUDIT_HEAD_FILE: &str = "audit.head";

/// Hash of the empty chain: the `previous_hash` of the first entry.
pub const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// The fields of one audit record before it is chained. Kept separate from
/// [`AuditEntry`] so the hash is computed over exactly what was recorded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditRecord {
    pub timestamp: Timestamp,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub task: Option<String>,
    pub actor: String,
    pub capability: String,
    pub request_digest: String,
    pub policy_decision: String,
    #[serde(default)]
    pub approval: Option<String>,
    pub effect: String,
    pub result: String,
}

/// A chained audit entry. `hash` commits to every field plus `previous_hash`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditEntry {
    pub timestamp: Timestamp,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub task: Option<String>,
    pub actor: String,
    pub capability: String,
    pub request_digest: String,
    pub policy_decision: String,
    #[serde(default)]
    pub approval: Option<String>,
    pub effect: String,
    pub result: String,
    pub previous_hash: String,
    pub hash: String,
}

impl AuditEntry {
    /// The unchained projection of this entry, used to recompute its hash.
    pub fn record(&self) -> AuditRecord {
        AuditRecord {
            timestamp: self.timestamp,
            session: self.session.clone(),
            task: self.task.clone(),
            actor: self.actor.clone(),
            capability: self.capability.clone(),
            request_digest: self.request_digest.clone(),
            policy_decision: self.policy_decision.clone(),
            approval: self.approval.clone(),
            effect: self.effect.clone(),
            result: self.result.clone(),
        }
    }
}

/// Chain verification failures. `index` is the zero-based entry position.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AuditError {
    #[error("audit chain is broken at entry {index}: previous_hash does not match")]
    BrokenLink { index: usize },
    #[error("audit entry {index} was modified: hash does not match its content")]
    Tampered { index: usize },
    #[error("audit chain is truncated: the head anchor does not match the last entry")]
    Truncated,
    #[error("audit log storage failure: {0}")]
    Io(String),
}

/// On-disk locations of the append-only chain and its independent head anchor.
#[derive(Debug, Clone)]
struct AuditStorage {
    log_path: PathBuf,
    head_path: PathBuf,
}

impl AuditStorage {
    fn new(dir: &Path) -> Self {
        Self {
            log_path: dir.join(AUDIT_LOG_FILE),
            head_path: dir.join(AUDIT_HEAD_FILE),
        }
    }

    /// Append one entry to `audit.log` and rewrite the `audit.head` anchor.
    fn persist(&self, entry: &AuditEntry) -> std::io::Result<()> {
        if let Some(parent) = self.log_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let line = serde_json::to_string(entry).map_err(std::io::Error::other)?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log_path)?;
        file.write_all(line.as_bytes())?;
        file.write_all(b"\n")?;
        file.flush()?;
        let tmp = self.head_path.with_extension("head.tmp");
        std::fs::write(&tmp, entry.hash.as_bytes())?;
        std::fs::rename(&tmp, &self.head_path)?;
        Ok(())
    }
}

/// In-memory append-only log, optionally mirrored to an append-only file with a
/// separate head anchor. Append is the only mutating operation.
#[derive(Debug, Default)]
pub struct AppendOnlyAuditLog {
    entries: Vec<AuditEntry>,
    storage: Option<AuditStorage>,
}

impl AppendOnlyAuditLog {
    pub fn new() -> Self {
        Self::default()
    }

    /// Open (or create) a persisted chain in `storage_dir`: reload `audit.log`,
    /// verify it from genesis and check the `audit.head` anchor before the
    /// broker may append. A tampered or truncated chain is rejected.
    pub fn open(storage_dir: &Path) -> Result<Self, AuditError> {
        let storage = AuditStorage::new(storage_dir);
        let entries = read_log(&storage.log_path)?;
        verify_chain(&entries)?;
        let expected = last_hash(&entries);
        match std::fs::read_to_string(&storage.head_path) {
            Ok(head) if head.trim() == expected => {}
            Ok(_) => return Err(AuditError::Truncated),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if !entries.is_empty() {
                    return Err(AuditError::Truncated);
                }
            }
            Err(error) => return Err(AuditError::Io(error.to_string())),
        }
        Ok(Self {
            entries,
            storage: Some(storage),
        })
    }

    pub fn entries(&self) -> &[AuditEntry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Append one record and return the chained entry. The previous hash is the
    /// last entry's hash, or [`GENESIS_HASH`] for the first.
    ///
    /// Fail closed: when persistence is enabled and the durable write fails the
    /// entry is *not* committed to the in-memory chain and the error is
    /// returned, so a caller can never report an effect as audited when the
    /// audit line never reached disk.
    pub fn append(&mut self, record: AuditRecord) -> Result<AuditEntry, AuditError> {
        let previous_hash = self
            .entries
            .last()
            .map(|entry| entry.hash.clone())
            .unwrap_or_else(|| GENESIS_HASH.to_string());
        let hash = entry_hash(&record, &previous_hash);
        let entry = AuditEntry {
            timestamp: record.timestamp,
            session: record.session,
            task: record.task,
            actor: record.actor,
            capability: record.capability,
            request_digest: record.request_digest,
            policy_decision: record.policy_decision,
            approval: record.approval,
            effect: record.effect,
            result: record.result,
            previous_hash,
            hash,
        };
        if let Some(storage) = &self.storage {
            storage
                .persist(&entry)
                .map_err(|error| AuditError::Io(error.to_string()))?;
        }
        self.entries.push(entry.clone());
        Ok(entry)
    }

    pub fn verify_chain(&self) -> Result<(), AuditError> {
        verify_chain(&self.entries)
    }
}

/// The anchor hash of a chain: the last entry's hash, or [`GENESIS_HASH`] when
/// the chain is empty.
fn last_hash(entries: &[AuditEntry]) -> String {
    entries
        .last()
        .map(|entry| entry.hash.clone())
        .unwrap_or_else(|| GENESIS_HASH.to_string())
}

/// Read a JSON-lines audit log. A missing file is an empty chain.
fn read_log(path: &Path) -> Result<Vec<AuditEntry>, AuditError> {
    match std::fs::read_to_string(path) {
        Ok(text) => text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                serde_json::from_str(line).map_err(|error| {
                    AuditError::Io(format!("audit log line is not a valid entry: {error}"))
                })
            })
            .collect(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(AuditError::Io(error.to_string())),
    }
}

/// Verify a persisted chain on disk: `audit.log` must link and hash from
/// genesis, and its final entry must match the independent `audit.head` anchor.
/// Cutting entries off the tail changes the last hash and is reported as
/// [`AuditError::Truncated`].
pub fn verify_persisted(storage_dir: &Path) -> Result<(), AuditError> {
    let storage = AuditStorage::new(storage_dir);
    let entries = read_log(&storage.log_path)?;
    verify_chain(&entries)?;
    let expected = last_hash(&entries);
    match std::fs::read_to_string(&storage.head_path) {
        Ok(head) if head.trim() == expected => Ok(()),
        Ok(_) => Err(AuditError::Truncated),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if entries.is_empty() {
                Ok(())
            } else {
                Err(AuditError::Truncated)
            }
        }
        Err(error) => Err(AuditError::Io(error.to_string())),
    }
}

/// Verify an entire chain from genesis: every link and every hash. Exposed so a
/// persisted chain can be re-verified after reload and tampering is detectable.
pub fn verify_chain(entries: &[AuditEntry]) -> Result<(), AuditError> {
    let mut previous = GENESIS_HASH.to_string();
    for (index, entry) in entries.iter().enumerate() {
        if entry.previous_hash != previous {
            return Err(AuditError::BrokenLink { index });
        }
        let expected = entry_hash(&entry.record(), &previous);
        if entry.hash != expected {
            return Err(AuditError::Tampered { index });
        }
        previous = entry.hash.clone();
    }
    Ok(())
}

/// `sha256(previous_hash || 0x0a || canonical_json(record))`.
fn entry_hash(record: &AuditRecord, previous_hash: &str) -> String {
    let canonical = serde_json::to_vec(record).expect("audit record is serializable");
    let mut hasher = Sha256::new();
    hasher.update(previous_hash.as_bytes());
    hasher.update(b"\n");
    hasher.update(&canonical);
    sha256_hex(&hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(actor: &str, effect: &str) -> AuditRecord {
        AuditRecord {
            timestamp: Timestamp::from_unix_seconds(1_800_000_000).unwrap(),
            session: Some("ses_1".to_string()),
            task: Some("tsk_1".to_string()),
            actor: actor.to_string(),
            capability: "file.read".to_string(),
            request_digest: "digest".to_string(),
            policy_decision: "ALLOW".to_string(),
            approval: None,
            effect: effect.to_string(),
            result: "SUCCEEDED".to_string(),
        }
    }

    #[test]
    fn chain_links_and_verifies() {
        let mut log = AppendOnlyAuditLog::new();
        let first = log.append(record("agent", "file.read")).unwrap();
        assert_eq!(first.previous_hash, GENESIS_HASH);
        let second = log.append(record("agent", "file.write")).unwrap();
        assert_eq!(second.previous_hash, first.hash);
        assert_ne!(first.hash, second.hash);
        assert_eq!(first.hash.len(), 64);
        assert!(log.verify_chain().is_ok());
    }

    #[test]
    fn persisted_storage_is_created_on_first_append() {
        let root = tempfile::tempdir().unwrap();
        let storage = root.path().join("audit");
        let mut log = AppendOnlyAuditLog::open(&storage).unwrap();
        assert!(!storage.exists());
        log.append(record("agent", "file.read")).unwrap();
        assert!(storage.join("audit.log").is_file());
        assert!(storage.join("audit.head").is_file());
    }

    #[test]
    fn tampering_breaks_verification() {
        let mut log = AppendOnlyAuditLog::new();
        log.append(record("agent", "file.read")).unwrap();
        log.append(record("agent", "file.write")).unwrap();
        let mut entries = log.entries().to_vec();
        entries[1].effect = "file.delete".to_string();
        assert_eq!(
            verify_chain(&entries),
            Err(AuditError::Tampered { index: 1 })
        );

        let mut entries = log.entries().to_vec();
        entries.remove(0);
        assert_eq!(
            verify_chain(&entries),
            Err(AuditError::BrokenLink { index: 0 })
        );
    }
}
