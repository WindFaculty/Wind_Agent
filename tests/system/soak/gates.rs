//! WA10 soak/release gate matrix (WA10-T04, T05, T06).
//!
//! * T04 / S15–S16 — a soak with resource exhaustion stays bounded, reports the
//!   reason and keeps goals/grants/pins.
//! * T05 — emergency stop and supervisor recovery revoke/stop with the right
//!   semantics and preserve the operation ledger.
//! * T06 — every S01–S16 scenario in scope has a runner and evidence; an
//!   unsupported capability is named explicitly.

use wind_evaluation::release::{
    aggregate_evidence, aggregate_release, evaluate_soak, ArtifactHash, CapabilityMaturity,
    Maturity, ReleaseGateInput, ReleaseManifest, ResourceCeiling, ScenarioEvidence, ScenarioId,
    ScenarioStatus, SoakSample,
};
use wind_supervisor::{
    emergency_stop, recover, EmergencyStopRequest, Incident, IncidentKind, RecoveryContext,
};

/// WA10-T04 / S15–S16 — soak + exhaustion + compaction is bounded with reasons.
#[test]
fn wa10_t04_soak_stays_bounded_and_preserves_pins_grants_and_goals() {
    let ceiling = ResourceCeiling {
        max_queued: 8,
        max_memory_bytes: 1_000,
        max_disk_bytes: 4_000,
    };

    let healthy_run: Vec<SoakSample> = (0..100)
        .map(|step| SoakSample {
            at_ms: step * 10,
            queued: (step % 6) as u32,
            memory_bytes: 500 + (step % 4) * 100,
            disk_bytes: 2_000 + step,
            compaction_pending: step < 90,
        })
        .collect();
    let bounded = evaluate_soak(ceiling, &healthy_run, 1_000, true, true, true);
    assert!(bounded.bounded);
    assert!(bounded.breaches.is_empty());
    assert!(bounded.compaction_completed);
    assert!(bounded.pins_preserved && bounded.grants_preserved && bounded.goals_preserved);

    // Resource exhaustion: the queue and disk blow the ceiling.
    let exhausted: Vec<SoakSample> = (0..10)
        .map(|step| SoakSample {
            at_ms: step * 10,
            queued: 20,
            memory_bytes: 900,
            disk_bytes: 5_000,
            compaction_pending: false,
        })
        .collect();
    let report = evaluate_soak(ceiling, &exhausted, 100, true, true, true);
    assert!(!report.bounded);
    assert!(report.breaches.iter().any(|entry| entry.contains("queue")));
    assert!(report.breaches.iter().any(|entry| entry.contains("disk")));
    assert_eq!(report.peak_queued, 20);

    // A run that never finishes compaction is not bounded either.
    let uncompacted = evaluate_soak(
        ceiling,
        &[SoakSample {
            at_ms: 0,
            queued: 1,
            memory_bytes: 1,
            disk_bytes: 1,
            compaction_pending: true,
        }],
        10,
        true,
        true,
        true,
    );
    assert!(!uncompacted.bounded);
    assert!(!uncompacted.compaction_completed);
}

/// WA10-T05 — emergency stop + supervisor recovery: revoke/stop semantics and an
/// intact ledger.
#[test]
fn wa10_t05_emergency_stop_and_recovery_preserve_the_ledger() {
    let stop = emergency_stop(
        &EmergencyStopRequest {
            reason: "operator halt after a beta breach".to_string(),
            revoked_credentials: vec!["router".to_string(), "beta-signing".to_string()],
        },
        &["task-1".to_string(), "capture-2".to_string()],
    );
    assert!(stop.stopped);
    assert!(stop.ledger_preserved, "stop must never delete the ledger");
    assert_eq!(stop.running_work_terminated.len(), 2);
    assert_eq!(stop.revoked_credentials.len(), 2);

    let context = RecoveryContext {
        last_good_available: true,
        backup_available: true,
        disk_ok: true,
        router_reachable: true,
        credential_rotation_required: false,
        running_work: vec!["task-1".to_string()],
    };

    // Supervisor recovery after a crash returns to the last-good release.
    let startup = recover(
        &Incident {
            kind: IncidentKind::StartupFailure,
            detail: "host exited during activation".to_string(),
            effect_ids: vec![],
        },
        &context,
    );
    assert!(startup.resolved && startup.resumed);

    // A stuck external effect stays unknown and blocks its own dispatch.
    let stuck = recover(
        &Incident {
            kind: IncidentKind::StuckUnknownEffect,
            detail: "publish may have landed".to_string(),
            effect_ids: vec!["op-publish-1".to_string()],
        },
        &context,
    );
    assert!(!stuck.resumed);
    assert_eq!(stuck.held_unknown, vec!["op-publish-1".to_string()]);
}

fn manifest() -> ReleaseManifest {
    ReleaseManifest {
        release_id: "rel-wa10".to_string(),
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
            runner: format!("tests/system/wa10/{}", id.as_str()),
            evidence_digest: format!("sha256:{}", id.as_str()),
            note: String::new(),
        })
        .collect()
}

/// WA10-T06 — S01–S16 in scope have a runner/evidence; unsupported is explicit.
#[test]
fn wa10_t06_every_in_scope_scenario_has_a_runner_and_unsupported_is_named() {
    let bundle = aggregate_evidence("wa10-run-1", &all_pass());
    assert!(
        bundle.missing.is_empty(),
        "every scenario must have evidence"
    );
    assert_eq!(bundle.entries.len(), ScenarioId::ALL.len());

    let report = aggregate_release(
        &ReleaseGateInput {
            scenarios: all_pass(),
            capabilities: vec![
                CapabilityMaturity {
                    capability: "coding".to_string(),
                    maturity: Maturity::Stable,
                    gate_ids: vec![ScenarioId::S01, ScenarioId::S02],
                },
                CapabilityMaturity {
                    capability: "recording".to_string(),
                    maturity: Maturity::Beta,
                    gate_ids: vec![ScenarioId::S16],
                },
            ],
        },
        manifest(),
    );
    assert!(report.manifest_valid);
    assert!(report.all_in_scope_pass);
    assert!(report.critical_unknowns.is_empty());
    assert!(report.unsupported.is_empty());

    // A capability missing a gate is downgraded and named, never advertised.
    let reduced: Vec<ScenarioEvidence> = all_pass()
        .into_iter()
        .filter(|entry| entry.id != ScenarioId::S16)
        .collect();
    let partial = aggregate_release(
        &ReleaseGateInput {
            scenarios: reduced,
            capabilities: vec![CapabilityMaturity {
                capability: "unreal".to_string(),
                maturity: Maturity::Experimental,
                gate_ids: vec![ScenarioId::S16],
            }],
        },
        manifest(),
    );
    assert!(!partial.all_in_scope_pass);
    assert!(partial.unsupported.contains(&"unreal".to_string()));
    assert!(partial.release_notes.contains("unreal"));
}
