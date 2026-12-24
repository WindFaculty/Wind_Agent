use std::time::{SystemTime, UNIX_EPOCH};

const CROCKFORD_BASE32: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Generates a 26-character Crockford Base32 ULID (48-bit UTC millisecond
/// timestamp + 80 bits of CSPRNG randomness).
#[must_use]
pub fn new_ulid() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
        & 0x0000_FFFF_FFFF_FFFF;

    // Combine random bytes from two v4 UUIDs avoiding their version/variant bits
    // so all 80 randomness bits are unbiased CSPRNG output.
    let a = uuid::Uuid::new_v4();
    let b = uuid::Uuid::new_v4();
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let rand_bytes: [u8; 10] = [
        ab[0], ab[1], ab[2], ab[3], ab[4], ab[5], bb[0], bb[1], bb[2], bb[3],
    ];

    let mut out = [0u8; 26];
    // Encode 48-bit timestamp into the first 10 Base32 characters (big-endian).
    let mut ts = millis;
    for slot in (0..10).rev() {
        out[slot] = CROCKFORD_BASE32[(ts & 0x1F) as usize];
        ts >>= 5;
    }
    // Encode 80-bit randomness (10 bytes = 16 Base32 characters).
    let mut rand_val: u128 = 0;
    for byte in rand_bytes {
        rand_val = (rand_val << 8) | u128::from(byte);
    }
    for slot in (10..26).rev() {
        out[slot] = CROCKFORD_BASE32[(rand_val & 0x1F) as usize];
        rand_val >>= 5;
    }
    String::from_utf8(out.to_vec()).expect("ASCII ULID")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ulid_is_26_crockford_base32_chars() {
        let id1 = new_ulid();
        let id2 = new_ulid();
        assert_eq!(id1.len(), 26);
        assert_eq!(id2.len(), 26);
        assert_ne!(id1, id2);
        for id in [&id1, &id2] {
            assert!(
                id.bytes().all(|b| CROCKFORD_BASE32.contains(&b)),
                "invalid char in {id}"
            );
        }
        assert!(id1[..10] <= id2[..10]);
    }
}
