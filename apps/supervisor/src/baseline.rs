//! Technical baseline release manifest (WP01).
//!
//! The baseline release must be described honestly. Two facts are encoded here:
//!
//! * the release built from `eea879a` is a **technical baseline**, not a stable
//!   product ready release — the GUI app is not finished yet (FND-02);
//! * the old F01–F26 campaign ran on `219a365`, the parent of `eea879a`, so its
//!   evidence cannot be cited as baseline acceptance and the manifest carries an
//!   explicit provenance disclosure of that mismatch.
//!
//! The manifest pins the digests of the core executables and requires an
//! immutable release directory. A caller supplies the observed digests; the
//! digest computation itself is the platform's job.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use wind_kernel::string_enum;

use crate::bootstrap::{verify_artifacts, ArtifactDigest, IntegrityReport};

/// The frozen baseline commit.
pub const BASELINE_COMMIT: &str = "eea879a907ae3d9da6d950d2861a6762ac7fcb32";
/// The commit the old 168-case campaign actually ran on (parent of the baseline).
pub const LEGACY_CAMPAIGN_COMMIT: &str = "219a365";
/// Executables whose digests the baseline release pins.
pub const CORE_EXECUTABLES: &[&str] = &["wind-host", "wind-cli", "wind-supervisor"];

string_enum!(
    /// How a release is allowed to be described.
    ReleaseClassification {
        TechnicalBaseline => "TECHNICAL_BASELINE",
        StableProductReady => "STABLE_PRODUCT_READY",
    }
);

/// The provenance gap between the baseline and the old campaign evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProvenanceDisclosure {
    pub baseline_commit: String,
    pub legacy_campaign_commit: String,
    /// The legacy commit is the parent of the baseline, not the baseline itself.
    pub legacy_campaign_is_parent: bool,
    /// Whether the old evidence may be used as baseline acceptance (never).
    pub legacy_evidence_usable: bool,
    pub warning: String,
}

impl ProvenanceDisclosure {
    /// The honest disclosure for the `eea879a` technical baseline.
    pub fn baseline_mismatch() -> Self {
        Self {
            baseline_commit: BASELINE_COMMIT.to_string(),
            legacy_campaign_commit: LEGACY_CAMPAIGN_COMMIT.to_string(),
            legacy_campaign_is_parent: true,
            legacy_evidence_usable: false,
            warning: format!(
                "the 168-case campaign ran on {LEGACY_CAMPAIGN_COMMIT}, the parent of {BASELINE_COMMIT}; its evidence must not be cited as baseline acceptance"
            ),
        }
    }
}

/// The baseline release manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BaselineManifest {
    pub commit_sha: String,
    pub classification: ReleaseClassification,
    pub provenance: ProvenanceDisclosure,
    /// Whether the GUI app is actually usable at this revision.
    pub gui_available: bool,
    /// The immutable release directory holding the pinned executables.
    pub release_dir: String,
    /// A release directory is read-only per contract/ACL.
    pub immutable: bool,
    pub artifacts: Vec<ArtifactDigest>,
}

impl BaselineManifest {
    /// The canonical technical baseline. It is deliberately classified
    /// `TECHNICAL_BASELINE` because no usable GUI app exists at `eea879a`.
    pub fn technical_baseline(
        release_dir: impl Into<String>,
        artifacts: Vec<ArtifactDigest>,
    ) -> Self {
        Self {
            commit_sha: BASELINE_COMMIT.to_string(),
            classification: ReleaseClassification::TechnicalBaseline,
            provenance: ProvenanceDisclosure::baseline_mismatch(),
            gui_available: false,
            release_dir: release_dir.into(),
            immutable: true,
            artifacts,
        }
    }

    pub fn pins(&self, name: &str) -> Option<&ArtifactDigest> {
        self.artifacts.iter().find(|pin| pin.name == name)
    }

    fn missing_core_executables(&self) -> Vec<String> {
        CORE_EXECUTABLES
            .iter()
            .filter(|name| self.pins(name).is_none())
            .map(|name| (*name).to_string())
            .collect()
    }

    /// Persist the manifest into its immutable release directory.
    pub fn write_to(&self, release_dir: &Path) -> std::io::Result<PathBuf> {
        fs::create_dir_all(release_dir)?;
        let path = release_dir.join("baseline-manifest.json");
        let rendered = serde_json::to_vec_pretty(self)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        fs::write(&path, rendered)?;
        Ok(path)
    }

    /// Read the manifest back from a release directory.
    pub fn read_from(release_dir: &Path) -> std::io::Result<Self> {
        let path = release_dir.join("baseline-manifest.json");
        let bytes = fs::read(&path)?;
        serde_json::from_slice(&bytes)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
    }
}

string_enum!(
    /// Why a baseline manifest was refused.
    BaselineRejection {
        CommitMismatch => "COMMIT_MISMATCH",
        MissingCoreArtifact => "MISSING_CORE_ARTIFACT",
        IntegrityFailed => "INTEGRITY_FAILED",
        ProvenanceMismatch => "PROVENANCE_MISMATCH",
        OverclaimedStable => "OVERCLAIMED_STABLE",
        MutableReleaseDir => "MUTABLE_RELEASE_DIR",
    }
);

/// The verdict over a baseline manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BaselineVerification {
    pub accepted: bool,
    pub code: Option<BaselineRejection>,
    pub reason: String,
    pub integrity: IntegrityReport,
}

impl BaselineVerification {
    fn reject(
        code: BaselineRejection,
        reason: impl Into<String>,
        integrity: IntegrityReport,
    ) -> Self {
        Self {
            accepted: false,
            code: Some(code),
            reason: reason.into(),
            integrity,
        }
    }

    pub fn is_accepted(&self) -> bool {
        self.accepted
    }
}

/// Verify a baseline manifest against observed on-disk digests.
pub fn verify_baseline(
    manifest: &BaselineManifest,
    observed: &[ArtifactDigest],
) -> BaselineVerification {
    let integrity = verify_artifacts(&manifest.artifacts, observed);

    if manifest.commit_sha != BASELINE_COMMIT {
        return BaselineVerification::reject(
            BaselineRejection::CommitMismatch,
            format!(
                "manifest commit {} is not the frozen baseline {BASELINE_COMMIT}",
                manifest.commit_sha
            ),
            integrity,
        );
    }
    if manifest.classification == ReleaseClassification::StableProductReady
        && !manifest.gui_available
    {
        return BaselineVerification::reject(
            BaselineRejection::OverclaimedStable,
            "a release with no usable GUI must not be classified stable product ready",
            integrity,
        );
    }
    if manifest.provenance.legacy_evidence_usable {
        return BaselineVerification::reject(
            BaselineRejection::ProvenanceMismatch,
            format!(
                "legacy campaign evidence ({}) cannot be used for baseline {}",
                manifest.provenance.legacy_campaign_commit, manifest.commit_sha
            ),
            integrity,
        );
    }
    if !manifest.immutable {
        return BaselineVerification::reject(
            BaselineRejection::MutableReleaseDir,
            format!(
                "release directory {} is not immutable",
                manifest.release_dir
            ),
            integrity,
        );
    }
    let missing = manifest.missing_core_executables();
    if !missing.is_empty() {
        return BaselineVerification::reject(
            BaselineRejection::MissingCoreArtifact,
            format!("core executables are not pinned: {}", missing.join(", ")),
            integrity,
        );
    }
    if !integrity.verified {
        return BaselineVerification::reject(
            BaselineRejection::IntegrityFailed,
            format!(
                "artifact integrity failed (tampered: {:?}, missing: {:?})",
                integrity.tampered, integrity.missing
            ),
            integrity,
        );
    }

    BaselineVerification {
        accepted: true,
        code: None,
        reason: "technical baseline verified".to_string(),
        integrity,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pins() -> Vec<ArtifactDigest> {
        CORE_EXECUTABLES
            .iter()
            .map(|name| ArtifactDigest::new(*name, format!("sha256:{name}")))
            .collect()
    }

    #[test]
    fn the_baseline_is_technical_and_discloses_the_provenance_gap() {
        let manifest = BaselineManifest::technical_baseline("C:/wind/releases/eea879a", pins());
        assert_eq!(
            manifest.classification,
            ReleaseClassification::TechnicalBaseline
        );
        assert!(manifest.provenance.legacy_campaign_is_parent);
        assert!(!manifest.provenance.legacy_evidence_usable);
        assert!(manifest.provenance.warning.contains("219a365"));
        let verification = verify_baseline(&manifest, &pins());
        assert!(verification.is_accepted(), "{}", verification.reason);
    }

    #[test]
    fn overclaiming_stable_without_a_gui_is_refused() {
        let mut manifest = BaselineManifest::technical_baseline("C:/wind/releases/eea879a", pins());
        manifest.classification = ReleaseClassification::StableProductReady;
        let verification = verify_baseline(&manifest, &pins());
        assert_eq!(
            verification.code,
            Some(BaselineRejection::OverclaimedStable)
        );
    }
}
