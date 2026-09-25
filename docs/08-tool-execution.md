# Tool Execution

Owner map:

| Bước | Crate / module |
|---|---|
| Tool Registry / Schema Validator | `wind-tooling` — `runtime/execution/wind-tooling/src/registry/` |
| Workspace Authority Check | `wind-workspace` — `runtime/workspace/wind-workspace/src/authority.rs` |
| Policy Engine (ALLOW/ASK/DENY) | `wind-security` — `runtime/security/wind-security/src/policy/engine.rs` |
| Approval | `wind-security` — `runtime/security/wind-security/src/approval/` |
| Sandbox Resolver | `wind-security` — `runtime/security/wind-security/src/sandbox/`, `infrastructure/platform/wind-platform/src/process/sandbox.rs` |
| Tool Executor + Result Normalizer | `wind-adapters` — `infrastructure/adapters/wind-adapters/src/tools/pipeline/`, `.../tools/concrete/` |
| Artifact handling | `wind-adapters` — `infrastructure/adapters/wind-adapters/src/filesystem/artifacts.rs` |
| Audit Event | `wind-security` — `runtime/security/wind-security/src/broker/audit.rs` |

```text
Model ToolCall
     │
     ▼
Canonical ToolCall
     │
     ▼
Tool Registry
     │
     ▼
Schema Validator
     │
     ▼
Workspace Authority Check
     │
     ▼
Policy Engine
     │
 ┌───┼────────────┐
 │   │            │
 ▼   ▼            ▼
ALLOW ASK         DENY
 │    │
 │    ▼
 │ Approval
 │    │
 └────┘
     │
     ▼
Sandbox Resolver
     │
     ▼
Tool Executor
     │
     ▼
Result Normalizer
     │
     ▼
Artifact handling
     │
     ▼
Audit Event
     │
     ▼
Agent Runtime
```

Ledger durable được ghi **trước** mọi side effect
(`migrations/sqlite/0004_tool_runtime.sql`):

```text
tool_operations   CREATED → VALIDATED → AUTHORIZED
                 → WAITING_APPROVAL (nếu ASK)
                 → DISPATCHING → DISPATCHED
                 → SUCCEEDED | FAILED | DENIED | CANCELLED | OUTCOME_UNKNOWN

tool_attempts     PREPARED → DISPATCHING → RUNNING
                 → EXITED | KILLED | FAILED | OUTCOME_UNKNOWN
```

`OUTCOME_UNKNOWN` là trạng thái bắt buộc khi không chứng minh được effect; nó
đi qua reconcile trước khi retry (invariant 77, 78).
