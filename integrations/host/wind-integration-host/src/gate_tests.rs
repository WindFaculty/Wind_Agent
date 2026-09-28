#[cfg(test)]
// Split out of `gate.rs` only to keep that file under the size ceiling; these
// are still private-item tests, which is why they live here rather than in the
// integration test directory.
use super::*;

/// The identity a granted resource and a leased resource are both built
/// from, so every kind the gate accepts has to canonicalize and to keep its
/// own prefix â€” a kind that collapsed onto another's would make two
/// different resources contend, or grant one while leasing another.
#[test]
fn every_kind_the_gate_maps_canonicalizes_under_its_own_prefix() {
    for (kind, prefix) in [
        ("file", "file:"),
        ("binary_asset", "binary_asset:"),
        ("blend_file", "binary_asset:"),
        ("asset_file", "binary_asset:"),
        ("editor", "editor:"),
        ("project", "project:"),
        ("desktop", "desktop:"),
        ("browser_context", "browser_context:"),
        ("browser_tab", "browser_tab:"),
        ("gpu", "gpu:"),
        ("encoder", "encoder:"),
        ("disk", "disk:"),
    ] {
        let canonical = canonical_resource(kind, "  Selected  Target ")
            .unwrap_or_else(|error| panic!("{kind} is mapped, so it canonicalizes: {error}"));
        assert!(
            canonical.starts_with(prefix),
            "{kind} canonicalized to {canonical}, not a {prefix} identity"
        );
    }
}

/// A kind nothing maps is refused by name. This is the property the whole
/// function exists for: an unmapped kind is never given an identity, so it
/// can be neither granted nor leased.
#[test]
fn a_genuinely_unknown_kind_is_refused_by_name() {
    for kind in ["quantum_flux", "Screen", "screen ", ""] {
        assert_eq!(
            canonical_resource(kind, "selected"),
            Err(GateError::UnknownResourceKind(kind.to_string())),
            "{kind:?} names no resource kind"
        );
    }
}

/// The capture kinds produce a real identity, distinct from `desktop`.
///
/// A screen capture must not be filed under a desktop-action identity: the
/// two are different capabilities, and collapsing them would make them
/// indistinguishable in the audit log, the lease table and the conflict
/// check. The identity the capture side builds for itself is
/// `screen:<target>` / `audio:<device>`, so those must be what the gate
/// produces â€” a grant built one way and a lease built another is exactly
/// the drift this function exists to prevent.
#[test]
fn a_capture_kind_canonicalizes_to_its_own_prefix() {
    assert_eq!(
        canonical_resource("screen", "monitor-1"),
        Ok("screen:monitor-1".to_string())
    );
    assert_eq!(
        canonical_resource("audio", "mic-1"),
        Ok("audio:mic-1".to_string())
    );
    // A screen capture is not a desktop action, and a recording is not a file.
    assert_ne!(
        canonical_resource("screen", "monitor-1").ok(),
        canonical_resource("desktop", "monitor-1").ok()
    );
    assert_eq!(
        canonical_resource("recording", "ses_1"),
        Ok("recording:ses_1".to_string())
    );
}
