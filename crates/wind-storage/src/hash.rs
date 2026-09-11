//! Canonical content hashing used by idempotency fingerprints, migration
//! checksums, artifact metadata and snapshot checksums.

use sha2::{Digest, Sha256};

/// Lowercase hex SHA-256 of the given bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Canonical JSON of a `serde_json::Value` with sorted keys (serde_json's
/// default map is a `BTreeMap`) and no whitespace. Used for idempotency
/// fingerprints so semantically equal payloads hash equally.
pub fn canonical_json(value: &serde_json::Value) -> String {
    serde_json::to_string(value).expect("canonical JSON serialization cannot fail")
}

/// SHA-256 of the canonical JSON encoding of a value.
pub fn payload_hash(value: &serde_json::Value) -> String {
    sha256_hex(canonical_json(value).as_bytes())
}
