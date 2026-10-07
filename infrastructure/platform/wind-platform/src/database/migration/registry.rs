//! The embedded migration registry.
//!
//! Split out of `migration.rs` when migration 0019 (desktop/12-film-davinci)
//! was added: the array is one `include_str!` entry per released migration, so
//! it grows with every one of them while the runner's checksum/ordering/apply
//! machinery does not. `migration.rs` owns that machinery and re-exports this
//! module's items, so callers do not know the split exists.
//!
//! Versions are an allowlist keyed by `version`, not a contiguous sequence:
//! 0017 (global asset library, desktop/02-assets) is absent from this branch's
//! base, so the upgrade path 0012 -> head must take whatever is embedded.

/// One released migration, embedded at build time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Migration {
    pub version: u32,
    pub name: &'static str,
    pub sql: &'static str,
}

pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "0001_initial",
        sql: include_str!("../../../../../../migrations/sqlite/0001_initial.sql"),
    },
    Migration {
        version: 2,
        name: "0002_task_agent_artifact_snapshot",
        sql: include_str!("../../../../../../migrations/sqlite/0002_task_agent_artifact_snapshot.sql"),
    },
    Migration {
        version: 3,
        name: "0003_model_gateway",
        sql: include_str!("../../../../../../migrations/sqlite/0003_model_gateway.sql"),
    },
    Migration {
        version: 4,
        name: "0004_tool_runtime",
        sql: include_str!("../../../../../../migrations/sqlite/0004_tool_runtime.sql"),
    },
    Migration {
        version: 5,
        name: "0005_working_set",
        sql: include_str!("../../../../../../migrations/sqlite/0005_working_set.sql"),
    },
    Migration {
        version: 6,
        name: "0006_delegation",
        sql: include_str!("../../../../../../migrations/sqlite/0006_delegation.sql"),
    },
    Migration {
        version: 7,
        name: "0007_control_execution",
        sql: include_str!("../../../../../../migrations/sqlite/0007_control_execution.sql"),
    },
    Migration {
        version: 8,
        name: "0008_control_execution_lifecycle",
        sql: include_str!("../../../../../../migrations/sqlite/0008_control_execution_lifecycle.sql"),
    },
    Migration {
        version: 9,
        name: "0009_integration_dispatch",
        sql: include_str!("../../../../../../migrations/sqlite/0009_integration_dispatch.sql"),
    },
    Migration {
        version: 10,
        name: "0010_control_execution_waiting_approval",
        sql: include_str!(
            "../../../../../../migrations/sqlite/0010_control_execution_waiting_approval.sql"
        ),
    },
    Migration {
        version: 11,
        name: "0011_delegation_writer",
        sql: include_str!("../../../../../../migrations/sqlite/0011_delegation_writer.sql"),
    },
    Migration {
        version: 12,
        name: "0012_delegation_inbox_epoch",
        sql: include_str!("../../../../../../migrations/sqlite/0012_delegation_inbox_epoch.sql"),
    },
    Migration {
        version: 13,
        name: "0013_delegation_attempt_reason",
        sql: include_str!("../../../../../../migrations/sqlite/0013_delegation_attempt_reason.sql"),
    },
    Migration {
        version: 14,
        name: "0014_turn_cancel_requested",
        sql: include_str!("../../../../../../migrations/sqlite/0014_turn_cancel_requested.sql"),
    },
    Migration {
        version: 15,
        name: "0015_model_request_attempts",
        sql: include_str!("../../../../../../migrations/sqlite/0015_model_request_attempts.sql"),
    },
    Migration {
        version: 16,
        name: "0016_model_attempt_caller_provenance",
        sql: include_str!(
            "../../../../../../migrations/sqlite/0016_model_attempt_caller_provenance.sql"
        ),
    },
    // 0017 (global asset library) is owned by a sibling worktree and is not in
    // this branch's base. Versions are an allowlist, not a sequence, so the
    // upgrade path 0012 -> head takes whatever is embedded (see migration.rs
    // test `the_attempt_reason_upgrades_an_existing_database_and_round_trips`).
    Migration {
        version: 18,
        name: "0018_film_core",
        sql: include_str!("../../../../../../migrations/sqlite/0018_film_core.sql"),
    },
    // desktop/12-film-davinci: durable Edit-stage state. Renumber on
    // integration when sibling branches register their own 0019+.
    Migration {
        version: 19,
        name: "0019_film_edit",
        sql: include_str!("../../../../../../migrations/sqlite/0019_film_edit.sql"),
    },
];

pub fn latest_version() -> u32 {
    MIGRATIONS.iter().map(|m| m.version).max().unwrap_or(0)
}

pub fn migration(version: u32) -> Option<&'static Migration> {
    MIGRATIONS.iter().find(|m| m.version == version)
}
