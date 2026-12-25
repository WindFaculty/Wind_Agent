//! Masking a secret that another process holds.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher as _, Hasher as _};
use std::sync::{Arc, OnceLock, PoisonError, RwLock};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::{REDACTED, registered_secrets};

/// Enough to recognise a secret in a text, not enough to learn it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretPrint {
    length: usize,
    /// Drawn for each print, so that equal secrets have different prints.
    salt: u64,
    /// Half of a rolling hash: tells cheaply where the digest is worth taking.
    hint: u32,
    digest: String,
}

impl SecretPrint {
    fn of(secret: &str) -> Self {
        let salt = RandomState::new().build_hasher().finish() | 1;
        Self {
            length: secret.len(),
            salt,
            hint: hint(rolling(secret.as_bytes(), salt)),
            digest: digest(secret.as_bytes(), salt),
        }
    }

    fn mask(&self, text: &str) -> Option<String> {
        let bytes = text.as_bytes();
        if self.length == 0 || bytes.len() < self.length {
            return None;
        }
        let leaving = (0..self.length).fold(1u64, |power, _| power.wrapping_mul(self.salt));
        let mut hash = rolling(&bytes[..self.length], self.salt);
        let (mut start, mut copied, mut masked) = (0, 0, String::new());
        loop {
            let end = start + self.length;
            if start >= copied
                && hint(hash) == self.hint
                && digest(&bytes[start..end], self.salt) == self.digest
            {
                masked.push_str(&text[copied..start]);
                masked.push_str(REDACTED);
                copied = end;
            }
            if end == bytes.len() {
                break;
            }
            hash = hash
                .wrapping_mul(self.salt)
                .wrapping_add(u64::from(bytes[end]))
                .wrapping_sub(u64::from(bytes[start]).wrapping_mul(leaving));
            start += 1;
        }
        (copied > 0).then(|| masked + &text[copied..])
    }
}

fn rolling(bytes: &[u8], salt: u64) -> u64 {
    bytes.iter().fold(0u64, |hash, byte| {
        hash.wrapping_mul(salt).wrapping_add(u64::from(*byte))
    })
}

const fn hint(hash: u64) -> u32 {
    (hash >> 32) as u32
}

fn digest(bytes: &[u8], salt: u64) -> String {
    let mut sha = Sha256::new();
    sha.update(salt.to_le_bytes());
    sha.update(bytes);
    format!("{:x}", sha.finalize())
}

static PRINTS: RwLock<Vec<SecretPrint>> = RwLock::new(Vec::new());

/// Masks from now on the secret `print` was taken of.
pub fn register_print(print: SecretPrint) {
    let mut prints = PRINTS.write().unwrap_or_else(PoisonError::into_inner);
    if !prints.contains(&print) {
        prints.push(print);
        // A secret that contains another is masked whole.
        prints.sort_by_key(|print| std::cmp::Reverse(print.length));
    }
}

pub(crate) fn mask_prints(text: &mut String) -> bool {
    let prints = PRINTS.read().unwrap_or_else(PoisonError::into_inner);
    let mut changed = false;
    for print in prints.iter() {
        if let Some(masked) = print.mask(text) {
            *text = masked;
            changed = true;
        }
    }
    changed
}

type Announce = Arc<dyn Fn(SecretPrint) + Send + Sync>;

static ANNOUNCE: OnceLock<Announce> = OnceLock::new();

/// Tells `announce` of every secret registered in this process, those known
/// already included. For a process whose results another one writes down.
pub fn announce_prints(announce: impl Fn(SecretPrint) + Send + Sync + 'static) {
    let announce: Announce = Arc::new(announce);
    // Held so that no secret is registered between the two steps.
    let known = registered_secrets()
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    let _ = ANNOUNCE.set(Arc::clone(&announce));
    for secret in known.iter() {
        announce(SecretPrint::of(secret));
    }
}

pub(crate) fn announce(secret: &str) {
    if let Some(announce) = ANNOUNCE.get() {
        announce(SecretPrint::of(secret));
    }
}

#[cfg(test)]
mod tests {
    use super::SecretPrint;

    #[test]
    fn a_print_masks_its_secret_wherever_it_is_and_nothing_else() {
        let secret = "khóa-rất-kín-9876543210";
        let print = SecretPrint::of(secret);
        assert_eq!(print.mask("không có gì ở đây, chỉ là một câu dài"), None);
        assert_eq!(print.mask("ngắn"), None);
        for (text, masked) in [
            (secret.to_owned(), "[REDACTED]"),
            (format!("{secret}{secret}"), "[REDACTED][REDACTED]"),
            (format!("trước-{secret}-sau ế"), "trước-[REDACTED]-sau ế"),
        ] {
            assert_eq!(print.mask(&text).as_deref(), Some(masked));
        }
    }

    #[test]
    fn a_print_does_not_carry_its_secret() {
        let secret = "sk-0123456789abcdef";
        let (one, two) = (SecretPrint::of(secret), SecretPrint::of(secret));
        assert_ne!(one, two);
        let wire = serde_json::to_string(&one).expect("encode");
        assert!(!wire.contains("0123"), "{wire}");
        let back: SecretPrint = serde_json::from_str(&wire).expect("decode");
        assert_eq!(back.mask(secret).as_deref(), Some("[REDACTED]"));
    }
}
