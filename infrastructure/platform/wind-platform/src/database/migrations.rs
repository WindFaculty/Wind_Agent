//! The released migration registry (ADR-012).
//!
//! The array lives here so adding migration 0022 does not raise the recorded
//! ceiling for `migration.rs`; its registry has been extracted and the public
//! `migration::MIGRATIONS` path remains available through a re-export.
//!
//! Versions are ordered and released: 0017 is the turn lease, 0018 the local
//! decision trace, 0019 the assets catalog, 0020 Film Studio, 0021 project
//! outputs, 0022 Unreal render persistence, and 0023 Resolve edit jobs.
//! Released SQL is immutable; the runner verifies the checksum of every applied migration.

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
    Migration {
        version: 17,
        name: "0017_turn_lease",
        sql: include_str!("../../../../../migrations/sqlite/0017_turn_lease.sql"),
    },
    Migration {
        version: 18,
        name: "0018_local_decision_trace",
        sql: include_str!("../../../../../migrations/sqlite/0018_local_decision_trace.sql"),
    },
    Migration {
        version: 19,
        name: "0019_assets",
        sql: include_str!("../../../../../migrations/sqlite/0019_assets.sql"),
    },
    Migration {
        version: 20,
        name: "0020_film_core",
        sql: include_str!("../../../../../migrations/sqlite/0020_film_core.sql"),
    },
    Migration {
        version: 21,
        name: "0021_projects_outputs",
        sql: include_str!("../../../../../migrations/sqlite/0021_projects_outputs.sql"),
    },
    Migration {
        version: 22,
        name: "0022_film_render",
        sql: include_str!("../../../../../migrations/sqlite/0022_film_render.sql"),
    },
    Migration {
        version: 23,
        name: "0023_film_edit",
        sql: include_str!("../../../../../migrations/sqlite/0023_film_edit.sql"),
    },
];
