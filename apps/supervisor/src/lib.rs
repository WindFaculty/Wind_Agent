//! `wind-supervisor` — minimal host lifecycle manager (WA03.P2.T2/T3).
//!
//! The supervisor owns the *process lifecycle* only: it starts the host,
//! notices when it dies and restarts it with a bounded exponential backoff and
//! a restart ceiling. It never owns task state and it never runs a tool; if the
//! host keeps crashing the supervisor gives up with a finite reason instead of
//! restarting forever.
//!
//! The control/backoff loop is written against [`Launcher`] so the restart
//! policy is tested deterministically without spawning processes.

#![allow(clippy::result_large_err)]

pub mod args;
pub mod baseline;
pub mod bootstrap;
pub mod bundle;
pub mod health;
pub mod holdout;
pub mod promotion;
pub mod recovery;
pub mod releases;
pub mod rollback;
pub mod runbook;
pub mod updates;

pub use args::{ArgError, SupervisorArgs};
pub use baseline::{
    verify_baseline, BaselineManifest, BaselineRejection, BaselineVerification,
    ProvenanceDisclosure, ReleaseClassification, BASELINE_COMMIT, CORE_EXECUTABLES,
    LEGACY_CAMPAIGN_COMMIT,
};
pub use bootstrap::{
    bootstrap, safe_diagnostics, sanitize_detail, verify_artifacts, ArtifactCheck, ArtifactDigest,
    BootstrapOutcome, BootstrapRejection, BootstrapRequest, DiagnosticEntry, DiagnosticReport,
    DiagnosticStatus, IntegrityReport,
};
pub use bundle::{
    copy_tree, default_user_scope_root, list_files, BundleFile, DependencyDetector,
    DependencyFinding, DependencyKind, DependencyReport, InstallReceipt, InstallRequest,
    InstallationManager, InstalledState, PrivateReleaseManifest, SignaturePolicy,
    UninstallDataPolicy, UninstallReceipt, UserScopeBundle, BUNDLE_DIR_NAME, BUNDLE_EXECUTABLES,
    BUNDLE_SUBDIRECTORIES, PRIVATE_RELEASE_VERSION,
};
pub use health::{
    evaluate as evaluate_health, evaluate_resources, slow_consumer, CrashLoopDetector, HealthProbe,
    HealthSnapshot, HealthState, ProbeKind, ResourceLimits, ResourceReport, ResourceSample,
};
pub use holdout::{
    CodingHoldoutSuite, GraderBoundary, HoldoutEvaluationReport, PilotCategory, PilotGrade,
    PilotGrader, PilotSubmission, PilotTask, SubmissionMetrics, MIN_PASS_RATE,
};
pub use promotion::{
    promote, Actor, ActorKind, PromotionDecision, PromotionRejection, PromotionRequest,
    SchemaCompatibility, UserAcceptanceRecord,
};
pub use recovery::{
    emergency_stop, recover, EmergencyStopOutcome, EmergencyStopRequest, Incident, IncidentKind,
    RecoveryContext, RecoveryOutcome, RecoveryStep, RecoveryStepStatus,
};
pub use releases::{ReleaseChannel, ReleaseManifest, ReleaseRegistry};
pub use rollback::{
    attempt_activation, rehearse, rollback, ActivationAttempt, ActivationPhase, RehearsalReport,
    RehearsalStep, RollbackFixture, RollbackPlan, RollbackReceipt, RollbackStep,
};
pub use runbook::{
    protocol_compatible, redact, DiagnosticExporter, DiagnosticInput, IncidentResolution,
    OperationalRunbook, RunbookAction, RunbookContext, RunbookIncident, SystemDiagnostics,
    MIN_FREE_DISK_BYTES,
};
pub use updates::{
    apply_update, check_preconditions, drain_or_pin, install_state_path, installed_state,
    uninstall_plan, upgrade_bundle, BackupSnapshot, BundleUpgradeOutcome, BundleUpgradeRequest,
    DataPolicy, DrainMode, DrainReport, RunningWork, UninstallPlan, UpdateCheck, UpdateOutcome,
    UpdatePhase, UpdatePreconditions, UpdateRejection, UpgradeHealth,
};

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupervisorOptions {
    pub channel: String,
    pub workspace_root: PathBuf,
    pub host_executable: PathBuf,
    pub max_restarts: u32,
    pub base_backoff: Duration,
    pub max_backoff: Duration,
    pub offline: bool,
    pub max_connections: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackoffPolicy {
    pub base: Duration,
    pub max: Duration,
}

impl BackoffPolicy {
    pub fn delay(&self, restart: u32) -> Duration {
        if restart == 0 {
            return Duration::ZERO;
        }
        let factor = 1u32 << restart.min(16).saturating_sub(1);
        self.base.saturating_mul(factor).min(self.max)
    }
}

/// Outcome of one host process, without leaking `std::process` details into the
/// policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostExit {
    Success,
    Failure { code: Option<i32> },
}

impl HostExit {
    pub fn is_success(self) -> bool {
        matches!(self, HostExit::Success)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupervisorReport {
    pub spawns: u32,
    pub restarts: u32,
    pub gave_up: bool,
    pub last_exit: HostExit,
}

pub trait Launcher {
    fn spawn(&mut self, generation: u64) -> Result<HostExit, SupervisorError>;
}

#[derive(Debug, thiserror::Error)]
pub enum SupervisorError {
    #[error("cannot start host: {0}")]
    Spawn(String),
    #[error("host execution failed: {0}")]
    Wait(String),
    #[error("release error: {reason}")]
    Release { reason: String },
}

/// Drive one host (and its restarts) to a terminal outcome.
pub fn supervise<L: Launcher>(
    mut launcher: L,
    max_restarts: u32,
    backoff: BackoffPolicy,
    generation_base: u64,
) -> Result<SupervisorReport, SupervisorError> {
    let mut spawns = 0u32;
    let mut restarts = 0u32;
    loop {
        spawns = spawns.saturating_add(1);
        let generation = generation_base.wrapping_add(spawns as u64);
        let exit = launcher.spawn(generation)?;
        if exit.is_success() {
            return Ok(SupervisorReport {
                spawns,
                restarts,
                gave_up: false,
                last_exit: exit,
            });
        }
        if restarts >= max_restarts {
            return Ok(SupervisorReport {
                spawns,
                restarts,
                gave_up: true,
                last_exit: exit,
            });
        }
        restarts += 1;
        let delay = backoff.delay(restarts);
        eprintln!(
            "wind-supervisor: host exited ({exit:?}); restart {restarts}/{max_restarts} in {} ms",
            delay.as_millis()
        );
        if !delay.is_zero() {
            std::thread::sleep(delay);
        }
    }
}

/// Production launcher: runs the host executable with the control arguments.
pub struct ProcessLauncher {
    executable: PathBuf,
    channel: String,
    workspace_root: PathBuf,
    offline: bool,
    max_connections: Option<u64>,
}

impl ProcessLauncher {
    pub fn new(options: &SupervisorOptions) -> Self {
        Self {
            executable: options.host_executable.clone(),
            channel: options.channel.clone(),
            workspace_root: options.workspace_root.clone(),
            offline: options.offline,
            max_connections: options.max_connections,
        }
    }
}

impl Launcher for ProcessLauncher {
    fn spawn(&mut self, generation: u64) -> Result<HostExit, SupervisorError> {
        let mut command = Command::new(&self.executable);
        command
            .arg("--channel")
            .arg(&self.channel)
            .arg("--workspace")
            .arg(&self.workspace_root)
            .arg("--generation")
            .arg(generation.to_string());
        if self.offline {
            command.arg("--offline");
        }
        if let Some(max) = self.max_connections {
            command.arg("--max-connections").arg(max.to_string());
        }
        let mut child = command
            .spawn()
            .map_err(|error| SupervisorError::Spawn(error.to_string()))?;
        let status = child
            .wait()
            .map_err(|error| SupervisorError::Wait(error.to_string()))?;
        Ok(if status.success() {
            HostExit::Success
        } else {
            HostExit::Failure {
                code: status.code(),
            }
        })
    }
}

/// Run the supervisor against a real host executable.
pub fn run(options: SupervisorOptions) -> Result<SupervisorReport, SupervisorError> {
    let backoff = BackoffPolicy {
        base: options.base_backoff,
        max: options.max_backoff,
    };
    let generation_base = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() as u64)
        .unwrap_or(1);
    supervise(
        ProcessLauncher::new(&options),
        options.max_restarts,
        backoff,
        generation_base,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    struct ScriptedLauncher {
        exits: VecDeque<HostExit>,
        generations: Vec<u64>,
    }

    impl ScriptedLauncher {
        fn new(exits: impl IntoIterator<Item = HostExit>) -> Self {
            Self {
                exits: exits.into_iter().collect(),
                generations: Vec::new(),
            }
        }
    }

    impl Launcher for ScriptedLauncher {
        fn spawn(&mut self, generation: u64) -> Result<HostExit, SupervisorError> {
            self.generations.push(generation);
            Ok(self
                .exits
                .pop_front()
                .unwrap_or(HostExit::Failure { code: Some(1) }))
        }
    }

    impl Launcher for &mut ScriptedLauncher {
        fn spawn(&mut self, generation: u64) -> Result<HostExit, SupervisorError> {
            (**self).spawn(generation)
        }
    }

    fn fast() -> BackoffPolicy {
        BackoffPolicy {
            base: Duration::ZERO,
            max: Duration::ZERO,
        }
    }

    #[test]
    fn backoff_grows_exponentially_and_is_capped() {
        let policy = BackoffPolicy {
            base: Duration::from_millis(100),
            max: Duration::from_millis(500),
        };
        assert_eq!(policy.delay(0), Duration::ZERO);
        assert_eq!(policy.delay(1), Duration::from_millis(100));
        assert_eq!(policy.delay(2), Duration::from_millis(200));
        assert_eq!(policy.delay(3), Duration::from_millis(400));
        assert_eq!(policy.delay(4), Duration::from_millis(500));
        assert_eq!(policy.delay(20), Duration::from_millis(500));
    }

    #[test]
    fn restarts_are_bounded_and_end_with_a_finite_reason() {
        let launcher = ScriptedLauncher::new([
            HostExit::Failure { code: Some(1) },
            HostExit::Failure { code: Some(1) },
            HostExit::Failure { code: Some(1) },
        ]);
        let report = supervise(launcher, 2, fast(), 100).unwrap();
        assert_eq!(report.spawns, 3);
        assert_eq!(report.restarts, 2);
        assert!(report.gave_up, "a restart storm must stop with a reason");
    }

    #[test]
    fn a_successful_host_is_not_restarted() {
        let mut launcher = ScriptedLauncher::new([HostExit::Success]);
        let report = supervise(&mut launcher, 5, fast(), 10).unwrap();
        assert_eq!(report.spawns, 1);
        assert!(!report.gave_up);
        assert!(report.last_exit.is_success());
        assert_eq!(launcher.generations, vec![11]);
    }

    #[test]
    fn recovery_from_one_crash_restarts_with_a_new_generation() {
        let mut launcher =
            ScriptedLauncher::new([HostExit::Failure { code: Some(1) }, HostExit::Success]);
        let report = supervise(&mut launcher, 3, fast(), 0).unwrap();
        assert_eq!(report.spawns, 2);
        assert_eq!(report.restarts, 1);
        assert!(!report.gave_up);
        assert_eq!(launcher.generations, vec![1, 2]);
    }
}
