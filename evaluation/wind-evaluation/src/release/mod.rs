//! Release evidence aggregation and gate (WA10.P6, T06).
//!
//! The evaluator aggregates the S01–S16 acceptance scenarios and the maturity
//! of every capability into one release decision. Two rules are absolute:
//!
//! * `NOT_RUN` and `BLOCKED` never count as a pass — an unexecuted scenario is
//!   a critical unknown, not a green light;
//! * a capability that is missing evidence is downgraded (or disabled) and the
//!   release notes say so, instead of advertising an unproven maturity.
//!
//! The release manifest is only accepted when it points at real revision,
//! config and artifact digests.

pub mod soak;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use wind_kernel::string_enum;

pub use soak::{evaluate_soak, ResourceCeiling, SoakReport, SoakSample};

string_enum!(
    /// The sixteen architecture acceptance scenarios.
    ScenarioId {
        S01 => "S01",
        S02 => "S02",
        S03 => "S03",
        S04 => "S04",
        S05 => "S05",
        S06 => "S06",
        S07 => "S07",
        S08 => "S08",
        S09 => "S09",
        S10 => "S10",
        S11 => "S11",
        S12 => "S12",
        S13 => "S13",
        S14 => "S14",
        S15 => "S15",
        S16 => "S16",
    }
);

string_enum!(
    /// Execution status of one scenario; only `Pass` counts.
    ScenarioStatus {
        Pass => "PASS",
        Fail => "FAIL",
        NotRun => "NOT_RUN",
        Blocked => "BLOCKED",
    }
);

impl ScenarioStatus {
    pub fn counts_as_pass(self) -> bool {
        matches!(self, ScenarioStatus::Pass)
    }

    pub fn is_unknown(self) -> bool {
        matches!(self, ScenarioStatus::NotRun | ScenarioStatus::Blocked)
    }
}

string_enum!(
    /// Per-capability maturity. `Stable` is the strongest claim.
    Maturity {
        Stable => "STABLE",
        Beta => "BETA",
        Experimental => "EXPERIMENTAL",
        Blocked => "BLOCKED",
        Disabled => "DISABLED",
    }
);

impl Maturity {
    /// The next weaker claim when evidence is missing.
    pub fn downgrade(self) -> Maturity {
        match self {
            Maturity::Stable => Maturity::Beta,
            Maturity::Beta => Maturity::Experimental,
            Maturity::Experimental => Maturity::Blocked,
            Maturity::Blocked => Maturity::Disabled,
            Maturity::Disabled => Maturity::Disabled,
        }
    }

    pub fn is_production(self) -> bool {
        matches!(self, Maturity::Stable)
    }
}

/// One executed (or missing) acceptance scenario with its evidence digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScenarioEvidence {
    pub id: ScenarioId,
    pub status: ScenarioStatus,
    pub runner: String,
    pub evidence_digest: String,
    pub note: String,
}

/// A capability's declared maturity and the scenarios that justify it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityMaturity {
    pub capability: String,
    pub maturity: Maturity,
    pub gate_ids: Vec<ScenarioId>,
}

/// One pinned artifact digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactHash {
    pub name: String,
    pub digest: String,
}

/// The tested release identity. Every digest must be real (non-empty, not a
/// placeholder) before the gate will consider the manifest complete.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseManifest {
    pub release_id: String,
    pub tested_revision: String,
    pub config_digest: String,
    pub schema_version: u64,
    pub accepted_digest: String,
    pub artifact_hashes: Vec<ArtifactHash>,
}

fn is_real_digest(value: &str) -> bool {
    let trimmed = value.trim();
    !trimmed.is_empty()
        && trimmed != "TODO"
        && trimmed != "PLACEHOLDER"
        && trimmed != "sha256:"
        && !trimmed.contains("placeholder")
}

impl ReleaseManifest {
    pub fn is_complete(&self) -> bool {
        is_real_digest(&self.release_id)
            && is_real_digest(&self.tested_revision)
            && is_real_digest(&self.config_digest)
            && is_real_digest(&self.accepted_digest)
            && !self.artifact_hashes.is_empty()
            && self.artifact_hashes.iter().all(|artifact| {
                is_real_digest(&artifact.digest) && !artifact.name.trim().is_empty()
            })
    }
}

/// Input to the release gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseGateInput {
    pub scenarios: Vec<ScenarioEvidence>,
    pub capabilities: Vec<CapabilityMaturity>,
}

/// One evidence file in the bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvidenceEntry {
    pub scenario: ScenarioId,
    pub runner: String,
    pub digest: String,
}

/// The evidence bundle written under `artifacts/evidence/target-v1/WA10/<run>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvidenceBundle {
    pub run_id: String,
    pub entries: Vec<EvidenceEntry>,
    pub missing: Vec<ScenarioId>,
}

/// Collect the executed scenarios into a bundle; unexecuted ones are explicit.
pub fn aggregate_evidence(
    run_id: impl Into<String>,
    scenarios: &[ScenarioEvidence],
) -> EvidenceBundle {
    let mut entries = Vec::new();
    let mut covered = Vec::new();
    for scenario in scenarios {
        if scenario.status.counts_as_pass() {
            covered.push(scenario.id);
            entries.push(EvidenceEntry {
                scenario: scenario.id,
                runner: scenario.runner.clone(),
                digest: scenario.evidence_digest.clone(),
            });
        }
    }
    let missing = ScenarioId::ALL
        .iter()
        .copied()
        .filter(|id| !covered.contains(id))
        .collect();
    EvidenceBundle {
        run_id: run_id.into(),
        entries,
        missing,
    }
}

/// A capability whose maturity was reduced for missing evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityDecision {
    pub capability: String,
    pub from: Maturity,
    pub to: Maturity,
    pub reason: String,
}

/// The final release gate report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseGateReport {
    pub manifest: ReleaseManifest,
    pub manifest_valid: bool,
    pub in_scope: Vec<ScenarioId>,
    pub critical_unknowns: Vec<ScenarioId>,
    pub failed: Vec<ScenarioId>,
    pub all_in_scope_pass: bool,
    pub capability_decisions: Vec<CapabilityDecision>,
    pub unsupported: Vec<String>,
    pub release_notes: String,
}

fn scenario_map(scenarios: &[ScenarioEvidence]) -> BTreeMap<ScenarioId, &ScenarioEvidence> {
    scenarios.iter().map(|entry| (entry.id, entry)).collect()
}

/// Aggregate scenarios and capabilities into one release decision.
pub fn aggregate_release(input: &ReleaseGateInput, manifest: ReleaseManifest) -> ReleaseGateReport {
    let observed = scenario_map(&input.scenarios);

    // Scope is the union of every enabled capability's gates; scenarios that
    // were run are always in scope even if no capability claims them.
    let mut in_scope: Vec<ScenarioId> = Vec::new();
    for capability in &input.capabilities {
        if capability.maturity == Maturity::Disabled {
            continue;
        }
        for id in &capability.gate_ids {
            if !in_scope.contains(id) {
                in_scope.push(*id);
            }
        }
    }
    for scenario in &input.scenarios {
        if !in_scope.contains(&scenario.id) {
            in_scope.push(scenario.id);
        }
    }
    in_scope.sort();

    let mut critical_unknowns = Vec::new();
    let mut failed = Vec::new();
    for id in &in_scope {
        match observed.get(id) {
            Some(entry) if entry.status.counts_as_pass() => {}
            Some(entry) if entry.status == ScenarioStatus::Fail => failed.push(*id),
            _ => critical_unknowns.push(*id),
        }
    }

    let mut capability_decisions = Vec::new();
    let mut unsupported = Vec::new();
    for capability in &input.capabilities {
        let missing: Vec<String> = capability
            .gate_ids
            .iter()
            .filter(|id| {
                observed
                    .get(id)
                    .map(|entry| !entry.status.counts_as_pass())
                    .unwrap_or(true)
            })
            .map(|id| id.as_str().to_string())
            .collect();
        if missing.is_empty() {
            continue;
        }
        let to = capability.maturity.downgrade();
        capability_decisions.push(CapabilityDecision {
            capability: capability.capability.clone(),
            from: capability.maturity,
            to,
            reason: format!("missing or failing evidence for {}", missing.join(", ")),
        });
        if matches!(to, Maturity::Blocked | Maturity::Disabled) {
            unsupported.push(capability.capability.clone());
        }
    }

    let manifest_valid = manifest.is_complete();
    let all_in_scope_pass = manifest_valid
        && critical_unknowns.is_empty()
        && failed.is_empty()
        && in_scope.iter().all(|id| {
            observed
                .get(id)
                .map(|entry| entry.status.counts_as_pass())
                .unwrap_or(false)
        });

    let release_notes = render_release_notes(
        &manifest,
        manifest_valid,
        &in_scope,
        &critical_unknowns,
        &failed,
        &capability_decisions,
        &unsupported,
    );

    ReleaseGateReport {
        manifest,
        manifest_valid,
        in_scope,
        critical_unknowns,
        failed,
        all_in_scope_pass,
        capability_decisions,
        unsupported,
        release_notes,
    }
}

#[allow(clippy::too_many_arguments)]
fn render_release_notes(
    manifest: &ReleaseManifest,
    manifest_valid: bool,
    in_scope: &[ScenarioId],
    critical_unknowns: &[ScenarioId],
    failed: &[ScenarioId],
    decisions: &[CapabilityDecision],
    unsupported: &[String],
) -> String {
    let mut notes = String::new();
    notes.push_str(&format!(
        "Release {} tested at revision {} (schema {}).\n",
        manifest.release_id, manifest.tested_revision, manifest.schema_version
    ));
    if !manifest_valid {
        notes.push_str("MANIFEST INCOMPLETE: revision/config/artifact digests are not all real.\n");
    }
    notes.push_str(&format!(
        "Acceptance scope: {} scenario(s).\n",
        in_scope.len()
    ));
    if !critical_unknowns.is_empty() {
        notes.push_str(&format!(
            "Critical unknowns (not pass): {}.\n",
            critical_unknowns
                .iter()
                .map(|id| id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if !failed.is_empty() {
        notes.push_str(&format!(
            "Failing scenarios: {}.\n",
            failed
                .iter()
                .map(|id| id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    for decision in decisions {
        notes.push_str(&format!(
            "{}: {} -> {} ({}).\n",
            decision.capability,
            decision.from.as_str(),
            decision.to.as_str(),
            decision.reason
        ));
    }
    if !unsupported.is_empty() {
        notes.push_str(&format!(
            "Unsupported capabilities: {}.\n",
            unsupported.join(", ")
        ));
    }
    notes.push_str(
        "Diagnostics: `wind doctor --json` and the redacted support bundle; secrets are never included.\n",
    );
    notes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> ReleaseManifest {
        ReleaseManifest {
            release_id: "rel-1".to_string(),
            tested_revision: "66bc2fa".to_string(),
            config_digest: "sha256:config".to_string(),
            schema_version: 3,
            accepted_digest: "sha256:accepted".to_string(),
            artifact_hashes: vec![ArtifactHash {
                name: "wind-host.exe".to_string(),
                digest: "sha256:host".to_string(),
            }],
        }
    }

    fn all_pass() -> Vec<ScenarioEvidence> {
        ScenarioId::ALL
            .iter()
            .map(|id| ScenarioEvidence {
                id: *id,
                status: ScenarioStatus::Pass,
                runner: format!("runner-{}", id.as_str()),
                evidence_digest: format!("sha256:{}", id.as_str().to_lowercase()),
                note: String::new(),
            })
            .collect()
    }

    fn coding(gates: Vec<ScenarioId>) -> CapabilityMaturity {
        CapabilityMaturity {
            capability: "coding".to_string(),
            maturity: Maturity::Stable,
            gate_ids: gates,
        }
    }

    #[test]
    fn a_not_run_scenario_is_a_critical_unknown_and_never_passes() {
        let mut scenarios = all_pass();
        scenarios[13].status = ScenarioStatus::NotRun; // S14
        let report = aggregate_release(
            &ReleaseGateInput {
                scenarios,
                capabilities: vec![coding(vec![ScenarioId::S14])],
            },
            manifest(),
        );
        assert!(!report.all_in_scope_pass);
        assert!(report.critical_unknowns.contains(&ScenarioId::S14));
        assert!(report.release_notes.contains("Critical unknowns"));
    }

    #[test]
    fn a_capability_without_evidence_is_downgraded_and_recorded() {
        let scenarios: Vec<ScenarioEvidence> = all_pass()
            .into_iter()
            .filter(|entry| entry.id != ScenarioId::S16)
            .collect();
        let report = aggregate_release(
            &ReleaseGateInput {
                scenarios,
                capabilities: vec![CapabilityMaturity {
                    capability: "recording".to_string(),
                    maturity: Maturity::Beta,
                    gate_ids: vec![ScenarioId::S16],
                }],
            },
            manifest(),
        );
        assert!(!report.all_in_scope_pass);
        assert_eq!(report.capability_decisions.len(), 1);
        assert_eq!(report.capability_decisions[0].to, Maturity::Experimental);
        assert!(report.release_notes.contains("recording"));
    }

    #[test]
    fn an_incomplete_manifest_blocks_release() {
        let mut bad = manifest();
        bad.artifact_hashes.clear();
        let report = aggregate_release(
            &ReleaseGateInput {
                scenarios: all_pass(),
                capabilities: vec![coding(vec![ScenarioId::S01])],
            },
            bad,
        );
        assert!(!report.manifest_valid);
        assert!(!report.all_in_scope_pass);
    }

    #[test]
    fn a_fully_passing_scope_releases() {
        let report = aggregate_release(
            &ReleaseGateInput {
                scenarios: all_pass(),
                capabilities: vec![coding(vec![ScenarioId::S01, ScenarioId::S02])],
            },
            manifest(),
        );
        assert!(report.all_in_scope_pass);
        assert!(report.capability_decisions.is_empty());
    }

    #[test]
    fn the_evidence_bundle_names_every_unexecuted_scenario() {
        let bundle = aggregate_evidence(
            "run-1",
            &[ScenarioEvidence {
                id: ScenarioId::S01,
                status: ScenarioStatus::Pass,
                runner: "r".to_string(),
                evidence_digest: "sha256:x".to_string(),
                note: String::new(),
            }],
        );
        assert_eq!(bundle.entries.len(), 1);
        assert_eq!(bundle.missing.len(), 15);
        assert!(!bundle.missing.contains(&ScenarioId::S01));
    }
}
