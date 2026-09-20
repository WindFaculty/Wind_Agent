//! `AssetManifest`: the durable provenance record of one generated asset.
//!
//! It binds the brief/request digests, the external task id, the pinned
//! model/API versions, every local file with its SHA-256, the credits spent,
//! rights/provenance evidence and the revision history. It can never carry the
//! API key.

use serde::{Deserialize, Serialize};

use crate::error::MeshyError;
use crate::hash::sha256_hex;

/// Current manifest schema version.
pub const ASSET_MANIFEST_SCHEMA_VERSION: u32 = 1;

/// Role of one local asset file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetFileRole {
    Model,
    Texture,
    Thumbnail,
}

impl AssetFileRole {
    pub fn as_str(self) -> &'static str {
        match self {
            AssetFileRole::Model => "model",
            AssetFileRole::Texture => "texture",
            AssetFileRole::Thumbnail => "thumbnail",
        }
    }
}

/// One file written to local storage, with its integrity checksum.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetFile {
    pub role: AssetFileRole,
    /// Forward-slash relative path under the asset storage root.
    pub relative_path: String,
    pub sha256: String,
    pub bytes: u64,
}

impl AssetFile {
    /// Re-hash the on-disk bytes and compare with the recorded checksum.
    pub fn verify(&self, root: &std::path::Path) -> Result<(), MeshyError> {
        let path = root.join(&self.relative_path);
        let bytes = std::fs::read(&path).map_err(|error| MeshyError::Io {
            message: format!("cannot read {}: {error}", path.display()),
        })?;
        let actual = sha256_hex(&bytes);
        if actual == self.sha256 {
            Ok(())
        } else {
            Err(MeshyError::Integrity {
                path: self.relative_path.clone(),
                expected: self.sha256.clone(),
                actual,
            })
        }
    }
}

/// Rights and provenance evidence for the generated asset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RightsEvidence {
    /// Provider terms under which the asset was produced.
    pub license: String,
    /// The generator identity reported by the provider.
    pub generator: String,
    /// Who owns the input brief (prompt) — never a credential.
    pub prompt_owner: String,
    /// Pointer to the raw receipt/task evidence (a URL or store key).
    pub evidence: String,
}

impl RightsEvidence {
    pub fn meshy(prompt_owner: impl Into<String>, evidence: impl Into<String>) -> Self {
        Self {
            license: "Meshy-AI-generated".to_string(),
            generator: "meshy".to_string(),
            prompt_owner: prompt_owner.into(),
            evidence: evidence.into(),
        }
    }
}

/// One modification of the asset (regeneration/adoption).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevisionRecord {
    pub revision: u32,
    pub task_id: String,
    pub reason: String,
    pub at_ms: i64,
}

impl RevisionRecord {
    pub fn first(task_id: impl Into<String>, at_ms: i64) -> Self {
        Self {
            revision: 1,
            task_id: task_id.into(),
            reason: "created".to_string(),
            at_ms,
        }
    }

    pub fn next(&self, reason: impl Into<String>, at_ms: i64) -> Self {
        Self {
            revision: self.revision.saturating_add(1),
            task_id: self.task_id.clone(),
            reason: reason.into(),
            at_ms,
        }
    }
}

/// The complete asset manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetManifest {
    pub schema_version: u32,
    pub asset_id: String,
    pub provider: String,
    pub brief_digest: String,
    pub request_digest: String,
    pub external_task_id: String,
    pub model_version: String,
    pub api_version: String,
    pub files: Vec<AssetFile>,
    pub total_bytes: u64,
    pub credits_spent: u32,
    pub rights: RightsEvidence,
    pub revisions: Vec<RevisionRecord>,
    pub created_at_ms: i64,
}

impl AssetManifest {
    /// Re-verify every file's SHA-256 against the on-disk bytes.
    pub fn verify_files(&self, root: &std::path::Path) -> Result<(), MeshyError> {
        for file in &self.files {
            file.verify(root)?;
        }
        Ok(())
    }
}

/// Redact any API-key-looking material from a string. Used defensively on
/// diagnostics that may quote provider text.
pub fn redact_secrets(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut redact = false;
    for token in text.split_inclusive(char::is_whitespace) {
        let trimmed = token.trim_end();
        if redact {
            out.push_str("[redacted]");
            redact = false;
        } else if trimmed.starts_with("Bearer") {
            out.push_str(trimmed);
            redact = true;
        } else if trimmed.starts_with("msy_") || trimmed.starts_with("sk-") {
            out.push_str("[redacted]");
        } else {
            out.push_str(trimmed);
        }
        if token.ends_with(char::is_whitespace) {
            out.push(' ');
        }
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redaction_removes_key_like_tokens() {
        let redacted = redact_secrets("auth Bearer msy_supersecret rest");
        assert!(!redacted.contains("msy_supersecret"));
        assert!(redacted.contains("rest"));
    }

    #[test]
    fn manifest_round_trips_without_secret_field() {
        let manifest = AssetManifest {
            schema_version: ASSET_MANIFEST_SCHEMA_VERSION,
            asset_id: "asset_1".to_string(),
            provider: "meshy".to_string(),
            brief_digest: "b".to_string(),
            request_digest: "r".to_string(),
            external_task_id: "t".to_string(),
            model_version: "meshy-4".to_string(),
            api_version: "v2".to_string(),
            files: vec![],
            total_bytes: 0,
            credits_spent: 20,
            rights: RightsEvidence::meshy("local", "receipt:1"),
            revisions: vec![RevisionRecord::first("t", 1)],
            created_at_ms: 1,
        };
        let json = serde_json::to_string(&manifest).unwrap();
        assert!(!json.to_lowercase().contains("api_key"));
        let parsed: AssetManifest = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, manifest);
    }
}
