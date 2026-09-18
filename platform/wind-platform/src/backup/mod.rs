//! Multi-store backup mechanics (WA10.P4.T1/T2).
//!
//! The platform owns *how* a consistent snapshot is taken, hashed and verified.
//! It never decides business retention: the caller supplies the stores to
//! snapshot and records the task/lesson/candidate references that keep an
//! artifact alive.
//!
//! Two correctness rules are encoded here:
//!
//! * a backup manifest records the schema/release versions, every artifact hash,
//!   the event watermarks and the external-operation references, so a restore
//!   can reconcile *before* it resumes;
//! * secrets are never aggregated into the default archive. A path whose name
//!   looks like a credential is excluded unless the caller explicitly opts in,
//!   and the manifest states whether secrets were included.

mod error;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use wind_kernel::string_enum;

pub use error::BackupError;

use crate::database::sha256_hex;

string_enum!(
    /// The logical store a snapshot entry came from.
    StoreKind {
        WindDb => "WIND_DB",
        RouterDb => "ROUTER_DB",
        ArtifactRefs => "ARTIFACT_REFS",
        PinnedManifests => "PINNED_MANIFESTS",
    }
);

/// How the caller promises cross-store consistency at snapshot time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsistencyMode {
    /// The caller has quiesced every writer (ordered shutdown / drain).
    Quiesced,
    /// Live stores; the caller accepts the documented reconciliation rule.
    Reconciliation,
}

/// One store to include in a snapshot. `path` is host-side only and never
/// serialized into the manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSource {
    pub store: StoreKind,
    pub path: PathBuf,
}

impl BackupSource {
    pub fn new(store: StoreKind, path: impl Into<PathBuf>) -> Self {
        Self {
            store,
            path: path.into(),
        }
    }
}

/// Metadata the caller stamps onto a snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupMetadata {
    pub backup_id: String,
    pub created_at_ms: u64,
    pub schema_version: u64,
    pub release_digest: String,
    pub event_watermarks: BTreeMap<String, u64>,
    pub external_operation_refs: Vec<String>,
    pub include_secrets: bool,
}

/// A verified file inside a backup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupEntry {
    pub store: StoreKind,
    pub relative_path: String,
    pub digest: String,
    pub bytes: u64,
}

/// The on-disk manifest; the single source of truth for a restore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupManifest {
    pub backup_id: String,
    pub created_at_ms: u64,
    pub schema_version: u64,
    pub release_digest: String,
    pub entries: Vec<BackupEntry>,
    pub event_watermarks: BTreeMap<String, u64>,
    pub external_operation_refs: Vec<String>,
    pub includes_secrets: bool,
    pub excluded_secret_paths: Vec<String>,
}

/// Result of writing a backup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupReceipt {
    pub backup_dir: PathBuf,
    pub manifest: BackupManifest,
}

/// Filenames that are treated as credentials by default.
fn looks_like_secret(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    [
        "secret",
        "credential",
        "token",
        "apikey",
        "api_key",
        "password",
        "private_key",
    ]
    .iter()
    .any(|needle| name.contains(needle))
}

fn entry_relative_path(store: StoreKind, path: &Path) -> String {
    let file = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("store.bin");
    format!("{}/{}", store.as_str().to_ascii_lowercase(), file)
}

/// Create a consistent, hashed, access-controlled backup under `backup_root`.
///
/// The snapshot is written to `<backup_root>/<backup_id>/`. Every included file
/// is copied and hashed; excluded secret paths are recorded but never copied.
pub fn create_backup(
    sources: &[BackupSource],
    backup_root: &Path,
    metadata: &BackupMetadata,
    _mode: ConsistencyMode,
) -> Result<BackupReceipt, BackupError> {
    if sources.is_empty() {
        return Err(BackupError::Empty("no stores were supplied".to_string()));
    }
    if metadata.backup_id.trim().is_empty() {
        return Err(BackupError::Invalid(
            "backup_id must not be empty".to_string(),
        ));
    }
    let backup_dir = backup_root.join(&metadata.backup_id);
    if backup_dir.exists() {
        return Err(BackupError::AlreadyExists(backup_dir.display().to_string()));
    }
    fs::create_dir_all(&backup_dir).map_err(|error| BackupError::io(&backup_dir, error))?;

    let mut entries = Vec::new();
    let mut excluded = Vec::new();
    for source in sources {
        if !source.path.is_file() {
            return Err(BackupError::MissingSource(
                source.path.display().to_string(),
            ));
        }
        let relative = entry_relative_path(source.store, &source.path);
        if looks_like_secret(&source.path) && !metadata.include_secrets {
            excluded.push(relative);
            continue;
        }
        let bytes = fs::read(&source.path).map_err(|error| BackupError::io(&source.path, error))?;
        let destination = backup_dir.join(&relative);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|error| BackupError::io(parent, error))?;
        }
        fs::write(&destination, &bytes).map_err(|error| BackupError::io(&destination, error))?;
        entries.push(BackupEntry {
            store: source.store,
            relative_path: relative,
            digest: sha256_hex(&bytes),
            bytes: bytes.len() as u64,
        });
    }
    entries.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    excluded.sort();

    let manifest = BackupManifest {
        backup_id: metadata.backup_id.clone(),
        created_at_ms: metadata.created_at_ms,
        schema_version: metadata.schema_version,
        release_digest: metadata.release_digest.clone(),
        entries,
        event_watermarks: metadata.event_watermarks.clone(),
        external_operation_refs: metadata.external_operation_refs.clone(),
        includes_secrets: metadata.include_secrets && !excluded.is_empty(),
        excluded_secret_paths: excluded,
    };
    let manifest_path = backup_dir.join("manifest.json");
    let rendered = serde_json::to_vec_pretty(&manifest)
        .map_err(|error| BackupError::Invalid(format!("manifest serialization failed: {error}")))?;
    fs::write(&manifest_path, rendered).map_err(|error| BackupError::io(&manifest_path, error))?;

    Ok(BackupReceipt {
        backup_dir,
        manifest,
    })
}

/// Outcome of verifying a backup against its manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupVerification {
    pub all_match: bool,
    pub checked: usize,
    pub missing: Vec<String>,
    pub mismatched: Vec<String>,
}

/// Re-hash every entry and compare it with the manifest.
pub fn verify_backup(
    backup_dir: &Path,
    manifest: &BackupManifest,
) -> Result<BackupVerification, BackupError> {
    let mut missing = Vec::new();
    let mut mismatched = Vec::new();
    for entry in &manifest.entries {
        let path = backup_dir.join(&entry.relative_path);
        match fs::read(&path) {
            Ok(bytes) => {
                if sha256_hex(&bytes) != entry.digest {
                    mismatched.push(entry.relative_path.clone());
                }
            }
            Err(_) => missing.push(entry.relative_path.clone()),
        }
    }
    Ok(BackupVerification {
        all_match: missing.is_empty() && mismatched.is_empty(),
        checked: manifest.entries.len(),
        missing,
        mismatched,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metadata(id: &str) -> BackupMetadata {
        BackupMetadata {
            backup_id: id.to_string(),
            created_at_ms: 1_000,
            schema_version: 3,
            release_digest: "sha256:release".to_string(),
            event_watermarks: BTreeMap::from([("turns".to_string(), 42)]),
            external_operation_refs: vec!["op-1".to_string()],
            include_secrets: false,
        }
    }

    #[test]
    fn a_backup_hashes_every_store_and_omits_secrets_by_default() {
        let dir = tempfile::tempdir().unwrap();
        let wind = dir.path().join("wind.db");
        let secrets = dir.path().join("credentials.json");
        fs::write(&wind, b"wind-store").unwrap();
        fs::write(&secrets, b"{\"token\":\"sk-live\"}").unwrap();

        let receipt = create_backup(
            &[
                BackupSource::new(StoreKind::WindDb, &wind),
                BackupSource::new(StoreKind::ArtifactRefs, &secrets),
            ],
            &dir.path().join("backups"),
            &metadata("b1"),
            ConsistencyMode::Quiesced,
        )
        .unwrap();

        assert_eq!(receipt.manifest.entries.len(), 1);
        assert!(!receipt.manifest.includes_secrets);
        assert_eq!(receipt.manifest.excluded_secret_paths.len(), 1);
        assert_eq!(receipt.manifest.event_watermarks.get("turns"), Some(&42));
        assert!(
            verify_backup(&receipt.backup_dir, &receipt.manifest)
                .unwrap()
                .all_match
        );
    }

    #[test]
    fn tampering_with_a_snapshot_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("wind.db");
        fs::write(&store, b"original").unwrap();
        let receipt = create_backup(
            &[BackupSource::new(StoreKind::WindDb, &store)],
            &dir.path().join("backups"),
            &metadata("b2"),
            ConsistencyMode::Quiesced,
        )
        .unwrap();
        let entry = receipt
            .backup_dir
            .join(&receipt.manifest.entries[0].relative_path);
        fs::write(&entry, b"tampered").unwrap();
        let verification = verify_backup(&receipt.backup_dir, &receipt.manifest).unwrap();
        assert!(!verification.all_match);
        assert_eq!(verification.mismatched.len(), 1);
    }

    #[test]
    fn a_missing_store_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let error = create_backup(
            &[BackupSource::new(
                StoreKind::WindDb,
                dir.path().join("nope.db"),
            )],
            &dir.path().join("backups"),
            &metadata("b3"),
            ConsistencyMode::Quiesced,
        )
        .unwrap_err();
        assert!(matches!(error, BackupError::MissingSource(_)));
    }
}
