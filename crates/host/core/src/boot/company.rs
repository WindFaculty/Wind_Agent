//! The company tier at start: a scheduled rollback, then the move of its data
//! into the orchestration tables.

use serde_json::json;
use windagent_setting_api::HostSettings;
use windagent_disk::ProfileRoot;
use windagent_types::WorkspaceId;

use windagent_host_base::base::settings::save_settings;
use windagent_host_schedules::scheduler::company_orch::{ApprovalsMigrationOutcome, MigrationOutcome, PendingRestoreOutcome, apply_pending_restore, ensure_approvals_migrated, ensure_migrated};
use windagent_host_base::work::WorkStore;
use windagent_log::HostLog;

/// PH22 follow-up: a scheduled rollback is applied before anything opens the
/// scheduler database, and it switches the new core off.
pub(super) fn restore(
    profile_root: &ProfileRoot,
    settings: &mut HostSettings,
) -> PendingRestoreOutcome {
    let outcome = apply_pending_restore(profile_root);
    if !matches!(outcome, PendingRestoreOutcome::None)
        && settings
            .company
            .as_ref()
            .is_some_and(|company| company.orchestration_core)
    {
        if let Some(company) = settings.company.as_mut() {
            company.orchestration_core = false;
        }
        if let Err(error) = save_settings(profile_root, settings) {
            eprintln!(
                "windagent-runtime-host: company restore: cannot persist legacy flag: {error}"
            );
        }
    }
    outcome
}

pub(super) fn report_restore(outcome: &PendingRestoreOutcome, host_log: &HostLog) {
    match outcome {
        PendingRestoreOutcome::None => {}
        PendingRestoreOutcome::Restored { backup_path } => {
            eprintln!(
                "windagent-runtime-host: company orchestration rollback restored backup {backup_path}"
            );
            host_log.log(
                "company_restore_applied",
                json!({ "backup_path": backup_path }),
            );
        }
        PendingRestoreOutcome::Failed { backup_path, error } => {
            eprintln!("windagent-runtime-host: company orchestration restore failed: {error}");
            host_log.log(
                "company_restore_failed",
                json!({ "backup_path": backup_path, "error": error }),
            );
        }
    }
}

/// PH22: moves the data once when the flag is on. Returns whether the company
/// tier runs on the orchestration tables.
pub(super) fn migrate(
    work: &WorkStore,
    profile_root: &ProfileRoot,
    settings: &HostSettings,
    fallback: Option<&WorkspaceId>,
    host_log: &HostLog,
) -> bool {
    let wants_company_core = settings
        .company
        .as_ref()
        .is_some_and(|company| company.orchestration_core);
    let active = if wants_company_core {
        match ensure_migrated(work, profile_root, fallback) {
            Ok(MigrationOutcome::Applied {
                backup_path,
                counts,
            }) => {
                eprintln!(
                    "windagent-runtime-host: company orchestration migration applied (backup {backup_path})"
                );
                host_log.log(
                    "company_migration_applied",
                    json!({ "backup_path": backup_path, "counts": counts }),
                );
                true
            }
            Ok(MigrationOutcome::AlreadyApplied) => true,
            Err(error) => {
                eprintln!(
                    "windagent-runtime-host: company migration failed, legacy path stays active: {error}"
                );
                host_log.log("company_migration_failed", json!({ "error": error }));
                false
            }
        }
    } else {
        false
    };
    // PH22 follow-up: a database migrated by the previous PH22 version
    // (main marker applied, `orch_approvals` sub-marker missing) still
    // needs its one-time approvals backfill even when the flag is off.
    if !wants_company_core {
        match ensure_approvals_migrated(work, profile_root) {
            Ok(ApprovalsMigrationOutcome::Applied {
                backup_path,
                migrated,
            }) => {
                eprintln!(
                    "windagent-runtime-host: company approvals migration applied ({migrated} rows, backup {backup_path})"
                );
                host_log.log(
                    "company_approvals_migration_applied",
                    json!({ "backup_path": backup_path, "migrated": migrated }),
                );
            }
            Ok(_) => {}
            Err(error) => {
                eprintln!("windagent-runtime-host: company approvals migration failed: {error}");
                host_log.log(
                    "company_approvals_migration_failed",
                    json!({ "error": error }),
                );
            }
        }
    }
    active
}
