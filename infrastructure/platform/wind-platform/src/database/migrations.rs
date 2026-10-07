//! The released migration registry (ADR-012).
//!
//! The array lives here rather than in `migration.rs` because that file crossed
//! the 1000-LOC architecture ceiling when 0018 was registered and its
//! `architecture-debt.toml` entry is a ceiling that may only shrink. The next
//! migration had to split the registry out instead of raising the baseline
//! (desktop/03's recorded instruction); `migration.rs` re-exports `MIGRATIONS`
//! so the public API and every existing caller are unchanged.
//!
//! Versions are an allowlist, not a sequence: 0017 (global asset library) is
//! owned by a sibling worktree and is absent here, and the runner applies
//! whatever is embedded. Released SQL is immutable; the runner verifies the
//! checksum of every applied migration.

use super::migration::Migration;

pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "0001_initial",
        sql: include_str!("../../../../../migrations/sqlite/0001_initial.sql"),
    },
    Migration {
        version: 2,
        name: "0002_task_agent_artifact_snapshot",
        sql: include_str!("../../../../../migrations/sqlite/0002_task_agent_artifact_snapshot.sql"),
    },
    Migration {
        version: 3,
        name: "0003_model_gateway",
        sql: include_str!("../../../../../migrations/sqlite/0003_model_gateway.sql"),
    },
    Migration {
        version: 4,
        name: "0004_tool_runtime",
        sql: include_str!("../../../../../migrations/sqlite/0004_tool_runtime.sql"),
    },
    Migration {
        version: 5,
        name: "0005_working_set",
        sql: include_str!("../../../../../migrations/sqlite/0005_working_set.sql"),
    },
    Migration {
        version: 6,
        name: "0006_delegation",
        sql: include_str!("../../../../../migrations/sqlite/0006_delegation.sql"),
    },
    Migration {
        version: 7,
        name: "0007_control_execution",
        sql: include_str!("../../../../../migrations/sqlite/0007_control_execution.sql"),
    },
    Migration {
        version: 8,
        name: "0008_control_execution_lifecycle",
        sql: include_str!("../../../../../migrations/sqlite/0008_control_execution_lifecycle.sql"),
    },
    Migration {
        version: 9,
        name: "0009_integration_dispatch",
        sql: include_str!("../../../../../migrations/sqlite/0009_integration_dispatch.sql"),
    },
    Migration {
        version: 10,
        name: "0010_control_execution_waiting_approval",
        sql: include_str!(
            "../../../../../migrations/sqlite/0010_control_execution_waiting_approval.sql"
        ),
    },
    Migration {
        version: 11,
        name: "0011_delegation_writer",
        sql: include_str!("../../../../../migrations/sqlite/0011_delegation_writer.sql"),
    },
    Migration {
        version: 12,
        name: "0012_delegation_inbox_epoch",
        sql: include_str!("../../../../../migrations/sqlite/0012_delegation_inbox_epoch.sql"),
    },
    Migration {
        version: 13,
        name: "0013_delegation_attempt_reason",
        sql: include_str!("../../../../../migrations/sqlite/0013_delegation_attempt_reason.sql"),
    },
    Migration {
        version: 14,
        name: "0014_turn_cancel_requested",
        sql: include_str!("../../../../../migrations/sqlite/0014_turn_cancel_requested.sql"),
    },
    Migration {
        version: 15,
        name: "0015_model_request_attempts",
        sql: include_str!("../../../../../migrations/sqlite/0015_model_request_attempts.sql"),
    },
    Migration {
        version: 16,
        name: "0016_model_attempt_caller_provenance",
        sql: include_str!(
            "../../../../../migrations/sqlite/0016_model_attempt_caller_provenance.sql"
        ),
    },
    // 0017 (global asset library) is owned by a sibling worktree and is not in
    // this branch's base. Versions are an allowlist, not a sequence, so the
    // upgrade path 0012 -> head takes whatever is embedded (see migration.rs
    // test `the_attempt_reason_upgrades_an_existing_database_and_round_trips`).
    Migration {
        version: 18,
        name: "0018_film_core",
        sql: include_str!("../../../../../migrations/sqlite/0018_film_core.sql"),
    },
    Migration {
        version: 19,
        name: "0019_film_render",
        sql: include_str!("../../../../../migrations/sqlite/0019_film_render.sql"),
    },
];
