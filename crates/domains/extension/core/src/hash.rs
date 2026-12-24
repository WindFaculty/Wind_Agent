//! SHA-256 helpers shared by the domain's content snapshots.

use sha2::{Digest, Sha256};

/// Lowercase hex SHA-256 of arbitrary bytes.
#[must_use]
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}
