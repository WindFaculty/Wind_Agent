# Recovery Model

Owner map:

| Bước | Crate / module |
|---|---|
| Rust Bootstrap | `wind-runtime` — `runtime/wind-runtime/src/composition/`; `apps/host` cho host độc lập |
| Open SQLite + Integrity check | `wind-platform` — `infrastructure/platform/wind-platform/src/database/store.rs`, `infrastructure/platform/wind-platform/src/database/integrity.rs` |
| Load unfinished sessions | `wind-session` — `agent/session/wind-session/src/recovery/coordinator.rs` |
| Load unfinished agents / tasks | `wind-agent` — `agent/wind-agent/src/scheduler/restart.rs` |
| Inspect leases | `wind-workspace` — `runtime/workspace/wind-workspace/src/resources/lease.rs` |
| Recover tool state | `wind-adapters` — `infrastructure/adapters/wind-adapters/src/tools/pipeline/reconcile.rs` |
| Recover workspace state | `wind-workspace` + `wind-platform` — `runtime/workspace/wind-workspace/src/worktrees/`, `infrastructure/platform/wind-platform/src/filesystem/handle_relative.rs` |
| Recover worker | `wind-platform` — `infrastructure/platform/wind-platform/src/ipc/` |
| Resume eligible tasks | `wind-agent` — `agent/wind-agent/src/scheduler/` |

```text
Process crash
     │
     ▼
Rust Bootstrap
     │
     ▼
Open SQLite
     │
     ▼
Integrity check
     │
     ▼
Load unfinished sessions
     │
     ▼
Load unfinished agents
     │
     ▼
Load unfinished tasks
     │
     ▼
Inspect leases
     │
     ▼
Recover tool state
     │
     ▼
Recover workspace state
     │
     ▼
Recover worker
     │
     ▼
Resume eligible tasks
```

Recovery never depends on Python memory.

Turn bị giữ khi restart đi qua `TurnPhase::RecoveryHold`: `TurnStateMachine`
từ chối mọi model step khi phase = `RECOVERY_HOLD`, và chỉ `ClearHold` mới mở lại
turn logic sau khi operator hoặc startup reconcile quyết định. Barrier để test là
`WIND_FAULT_POINT` (`infrastructure/platform/wind-platform/src/database/fault.rs`),
harness: `scripts/wa00-fault-harness.ps1`.

## Python Failure Model

```text
Python Worker
    │
    X crash
    │
    ▼
Rust detects EOF/process exit
    │
    ▼
mark intelligence unavailable
    │
    ▼
persist event
    │
    ▼
restart worker
    │
    ├── success
    │      │
    │      ▼
    │   retry advisory call
    │
    └── failure
           │
           ▼
    deterministic Rust fallback
```

- Agent runtime remains alive.
- Session remains durable.
- Tools remain operational.
