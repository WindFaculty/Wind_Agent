//! Rollback authority and rehearsal (WA09.P5.T2/T3).
//!
//! The supervisor can atomically restore the last-good stable release and the
//! schema it ran under. A crash at any activation/migration boundary leaves a
//! deterministic state — never a half-applied mixed release. External effects
//! (an email sent, a page published) are reported as *not* undone, and any data
//! loss scope is stated explicitly rather than hidden.

use serde::{Deserialize, Serialize};
use wind_kernel::string_enum;

use crate::releases::{ReleaseManifest, ReleaseRegistry};

string_enum!(
    /// Ordered rollback steps.
    RollbackStep {
        Quiesce => "QUIESCE",
        Snapshot => "SNAPSHOT",
        SwapBinary => "SWAP_BINARY",
        MigrateSchema => "MIGRATE_SCHEMA",
        RestoreData => "RESTORE_DATA",
        Verify => "VERIFY",
    }
);

string_enum!(
    /// Activation phases a crash can land on.
    ActivationPhase {
        Preflight => "PREFLIGHT",
        Snapshot => "SNAPSHOT",
        SwapBinary => "SWAP_BINARY",
        MigrateSchema => "MIGRATE_SCHEMA",
        Activate => "ACTIVATE",
        Verify => "VERIFY",
        Committed => "COMMITTED",
    }
);

/// The plan for one binary+data rollback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RollbackPlan {
    pub from_release_digest: String,
    pub to_release_digest: String,
    pub from_schema: u64,
    pub to_schema: u64,
    pub restore_required: bool,
    /// Recovery point objective; `None` means no data restore (binary only).
    pub rpo_ms: Option<u64>,
    pub data_loss_scope: String,
    /// External effects already emitted (email, publish) that rollback cannot undo.
    pub external_effects: Vec<String>,
}

/// Fixture hook used by the rehearsal; each step reports success.
pub trait RollbackFixture {
    fn execute(&mut self, step: RollbackStep) -> bool;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RehearsalStep {
    pub step: RollbackStep,
    pub ok: bool,
}

/// Result of a rollback rehearsal on a fixture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RehearsalReport {
    pub steps: Vec<RehearsalStep>,
    pub passed: bool,
    pub data_loss_scope: String,
    pub rpo_ms: Option<u64>,
    pub external_effects_undone: bool,
    pub external_effects: Vec<String>,
}

/// Rehearse a rollback plan without touching a live release.
pub fn rehearse(plan: &RollbackPlan, fixture: &mut impl RollbackFixture) -> RehearsalReport {
    let mut steps = Vec::new();
    for step in [
        RollbackStep::Quiesce,
        RollbackStep::Snapshot,
        RollbackStep::SwapBinary,
        RollbackStep::MigrateSchema,
        RollbackStep::RestoreData,
        RollbackStep::Verify,
    ] {
        // Data restore is skipped when the plan is binary-only.
        if step == RollbackStep::RestoreData && !plan.restore_required {
            continue;
        }
        let ok = fixture.execute(step);
        steps.push(RehearsalStep { step, ok });
    }
    RehearsalReport {
        passed: steps.iter().all(|step| step.ok),
        steps,
        data_loss_scope: plan.data_loss_scope.clone(),
        rpo_ms: plan.rpo_ms,
        external_effects_undone: plan.external_effects.is_empty(),
        external_effects: plan.external_effects.clone(),
    }
}

/// The observable result of an activation attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActivationAttempt {
    pub committed: bool,
    pub crash_phase: Option<ActivationPhase>,
    pub stable_release: Option<String>,
    pub schema: u64,
    pub note: String,
}

/// Attempt to make `candidate` stable. If `crash_at` is set, simulate a crash at
/// that phase and restore the last-good release and schema instead of committing.
pub fn attempt_activation(
    registry: &mut ReleaseRegistry,
    candidate: ReleaseManifest,
    crash_at: Option<ActivationPhase>,
) -> ActivationAttempt {
    match crash_at {
        None => {
            registry.select_stable(candidate.clone());
            ActivationAttempt {
                committed: true,
                crash_phase: None,
                stable_release: registry.stable_digest().map(str::to_string),
                schema: registry.stable_schema().unwrap_or(candidate.schema_version),
                note: "activation committed atomically".to_string(),
            }
        }
        Some(phase) => {
            // A crash can occur before the new stable is selected; the old
            // release is still the only stable release and remains selected.
            if phase == ActivationPhase::Committed {
                registry.select_stable(candidate);
                return ActivationAttempt {
                    committed: true,
                    crash_phase: None,
                    stable_release: registry.stable_digest().map(str::to_string),
                    schema: registry.stable_schema().unwrap_or_default(),
                    note: "crash after commit is a no-op".to_string(),
                };
            }
            registry.remember_last_good();
            let restored = registry.restore_last_good();
            ActivationAttempt {
                committed: false,
                crash_phase: Some(phase),
                stable_release: registry.stable_digest().map(str::to_string),
                schema: registry.stable_schema().unwrap_or_default(),
                note: if restored {
                    "crashed before commit; last-good release and schema restored".to_string()
                } else {
                    "crashed before commit; no last-good release to restore".to_string()
                },
            }
        }
    }
}

/// Receipt produced by a real rollback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RollbackReceipt {
    pub restored: bool,
    pub restored_digest: Option<String>,
    pub schema: u64,
    pub data_loss_scope: String,
    pub rpo_ms: Option<u64>,
    /// External effects (sent email, published page) are never claimed undone.
    pub external_effects_undone: bool,
    pub external_effects: Vec<String>,
    pub reason: String,
}

/// Restore the last-good stable release. `restored = false` with a finite reason
/// when there is nothing to restore.
pub fn rollback(registry: &mut ReleaseRegistry, plan: &RollbackPlan) -> RollbackReceipt {
    let restored = registry.restore_last_good();
    RollbackReceipt {
        restored,
        restored_digest: registry.stable_digest().map(str::to_string),
        schema: registry.stable_schema().unwrap_or(plan.to_schema),
        data_loss_scope: plan.data_loss_scope.clone(),
        rpo_ms: plan.rpo_ms,
        external_effects_undone: plan.external_effects.is_empty(),
        external_effects: plan.external_effects.clone(),
        reason: if restored {
            "last-good release restored".to_string()
        } else {
            "no last-good release is recorded".to_string()
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        fail: Option<RollbackStep>,
    }

    impl RollbackFixture for Fixture {
        fn execute(&mut self, step: RollbackStep) -> bool {
            self.fail != Some(step)
        }
    }

    fn plan() -> RollbackPlan {
        RollbackPlan {
            from_release_digest: "sha256:new".to_string(),
            to_release_digest: "sha256:old".to_string(),
            from_schema: 2,
            to_schema: 1,
            restore_required: true,
            rpo_ms: Some(60_000),
            data_loss_scope: "writes after the last snapshot (<= 60s)".to_string(),
            external_effects: vec!["email:notification".to_string()],
        }
    }

    #[test]
    fn rehearsal_reports_steps_and_never_claims_an_external_effect_undone() {
        let report = rehearse(&plan(), &mut Fixture { fail: None });
        assert!(report.passed);
        assert_eq!(report.steps.len(), 6);
        assert!(!report.external_effects_undone);
        assert_eq!(report.rpo_ms, Some(60_000));
    }

    #[test]
    fn a_data_restore_failure_fails_the_rehearsal() {
        let report = rehearse(
            &plan(),
            &mut Fixture {
                fail: Some(RollbackStep::RestoreData),
            },
        );
        assert!(!report.passed);
    }
}
