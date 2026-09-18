//! Canonical content hashing for candidate bundles and experiment inputs.
//!
//! A candidate is immutable once built: its identity is the SHA-256 of its
//! manifest content. Any field change produces a different digest, which makes
//! every prior piece of evidence invalid for the new bundle.

use sha2::{Digest, Sha256};

use crate::EvolutionError;

/// Lowercase hex SHA-256 with a `sha256:` prefix, matching the repository-wide
/// digest vocabulary.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(71);
    out.push_str("sha256:");
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// SHA-256 over the canonical JSON encoding of a value. Struct field order is
/// stable and maps are `BTreeMap`, so the bytes are deterministic.
pub fn digest_json<T: serde::Serialize>(value: &T) -> Result<String, EvolutionError> {
    let bytes = serde_json::to_vec(value).map_err(|error| EvolutionError::InvalidManifest {
        subject: "serialization".to_string(),
        detail: error.to_string(),
    })?;
    Ok(sha256_hex(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_is_prefixed_and_stable() {
        let first = sha256_hex(b"wind");
        assert!(first.starts_with("sha256:"));
        assert_eq!(first, sha256_hex(b"wind"));
        assert_ne!(first, sha256_hex(b"wind2"));
    }
}
