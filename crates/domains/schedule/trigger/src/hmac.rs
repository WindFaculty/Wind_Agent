//! HMAC-SHA256 for GitHub webhook signatures (`X-Hub-Signature-256`).
//! Implemented directly on `sha2` (RFC 2104) so no extra crate is needed.

use sha2::{Digest, Sha256};

const BLOCK_SIZE: usize = 64;

/// HMAC-SHA256 over `data` with `key`.
#[must_use]
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut block_key = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let digest = Sha256::digest(key);
        block_key[..digest.len()].copy_from_slice(&digest);
    } else {
        block_key[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    for byte in block_key {
        inner.update([byte ^ 0x36]);
    }
    inner.update(data);
    let inner_digest = inner.finalize();
    let mut outer = Sha256::new();
    for byte in block_key {
        outer.update([byte ^ 0x5c]);
    }
    outer.update(inner_digest);
    let digest = outer.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// Lowercase hex of `bytes` (used by tests and diagnostics).
#[cfg(test)]
#[must_use]
pub fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Decodes an even-length lowercase/uppercase hex string.
fn hex_decode(raw: &str) -> Option<Vec<u8>> {
    if !raw.len().is_multiple_of(2) {
        return None;
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out.push(u8::try_from(hi * 16 + lo).ok()?);
    }
    Some(out)
}

/// Constant-time byte comparison (length mismatch returns false; no early
/// exit on content).
#[must_use]
pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

/// Verifies a GitHub `X-Hub-Signature-256` header (`sha256=<64 hex>`) against
/// the raw request body and the stored secret.
#[must_use]
pub fn verify_github_signature(secret: &str, body: &[u8], header: &str) -> bool {
    let Some(hex) = header.trim().strip_prefix("sha256=") else {
        return false;
    };
    let Some(expected) = hex_decode(hex.trim()) else {
        return false;
    };
    if expected.len() != 32 {
        return false;
    }
    let actual = hmac_sha256(secret.as_bytes(), body);
    constant_time_eq(&actual, &expected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_matches_rfc4231_test_case_2() {
        // RFC 4231 test case 2: key "Jefe", data "what do ya want for nothing?"
        let digest = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            hex_encode(&digest),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        let digest = hmac_sha256(&[0x0b; 20], b"Hi There");
        assert_eq!(
            hex_encode(&digest),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
    }

    #[test]
    fn signature_verification_accepts_exact_match_and_rejects_tampering() {
        let secret = "0123456789abcdef";
        let body = br#"{"action":"opened"}"#;
        let sig = format!(
            "sha256={}",
            hex_encode(&hmac_sha256(secret.as_bytes(), body))
        );
        assert!(verify_github_signature(secret, body, &sig));
        let upper = format!(
            "sha256={}",
            hex_encode(&hmac_sha256(secret.as_bytes(), body)).to_uppercase()
        );
        assert!(verify_github_signature(secret, body, &upper));
        assert!(!verify_github_signature(secret, body, ""));
        assert!(!verify_github_signature(
            secret,
            body,
            &sig[..sig.len() - 1]
        ));
        assert!(!verify_github_signature(
            secret,
            body,
            &sig.replace("sha256=", "")
        ));
        assert!(!verify_github_signature(
            secret,
            b"{\"action\":\"closed\"}",
            &sig
        ));
        assert!(!verify_github_signature("wrong-secret", body, &sig));
        assert!(!verify_github_signature(secret, body, "sha256=zzzz"));
        assert!(!verify_github_signature(secret, body, "sha1=abcd"));
    }

    #[test]
    fn constant_time_eq_checks_length_and_content() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
        assert!(constant_time_eq(b"", b""));
    }
}
