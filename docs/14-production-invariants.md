# Production Invariants

Normative contract: 100 invariants referenced by ID from
[invariant-traceability.md](architecture/invariant-traceability.md)
(owner / phase / verification type / evidence / status),
[mvp-acceptance.md](operations/mvp-acceptance.md) và các kịch bản UC.
**Numbering is stable — append, never renumber.**

This file states the rules. It does not claim they are all verified: the
traceability table owns that, and it must not mark an invariant as met without
real evidence.

## 1. Who owns what

| Cluster | Owner crate | Module |
|---|---|---|
| Identity, error, time, cancellation, event primitives | `wind-kernel` | `core/kernel/wind-kernel/src/identity.rs`, `core/kernel/wind-kernel/src/error.rs`, `core/kernel/wind-kernel/src/time.rs`, `core/kernel/wind-kernel/src/cancellation.rs`, `core/kernel/wind-kernel/src/event.rs` |
| Session/turn/task/agent state, execution loop, cancellation, verification, recovery | `wind-agent` | `agent/wind-agent/src/domain/`, `agent/wind-agent/src/execution/`, `agent/wind-agent/src/termination/`, `agent/wind-agent/src/cancellation/`, `agent/wind-agent/src/verification/`, `agent/wind-agent/src/recovery/`, `agent/wind-agent/src/scheduler/` |
| Session lifecycle, history, snapshot, recovery hold | `wind-session` | `agent/session/wind-session/src/lifecycle/`, `agent/session/wind-session/src/history/`, `agent/session/wind-session/src/recovery/` |
| Policy, approval, grants, capability broker, sandbox preflight | `wind-security` | `runtime/security/wind-security/src/policy/`, `runtime/security/wind-security/src/approval/`, `runtime/security/wind-security/src/grants/`, `runtime/security/wind-security/src/broker/`, `runtime/security/wind-security/src/sandbox/` |
| Workspace authority, protected paths, resource identity/lease, worktrees | `wind-workspace` | `runtime/workspace/wind-workspace/src/authority.rs`, `runtime/workspace/wind-workspace/src/path.rs`, `runtime/workspace/wind-workspace/src/resources/`, `runtime/workspace/wind-workspace/src/worktrees/` |
| Tool descriptor, validation, state machine | `wind-tooling` | `runtime/execution/wind-tooling/src/domain/`, `runtime/execution/wind-tooling/src/registry/`, `runtime/execution/wind-tooling/src/lifecycle/` |
| Model domain, catalog, routing, streaming, access policy | `wind-model` | `services/router/wind-model/src/` |
| Standalone router service, credential pool, request lifecycle | `wind-router` | `services/router/wind-router/src/` |
| SQLite mechanics, migrations, writer queue, filesystem, process/job object, logging/redaction, named-pipe IPC | `wind-platform` | `infrastructure/platform/wind-platform/src/database/`, `infrastructure/platform/wind-platform/src/filesystem/`, `infrastructure/platform/wind-platform/src/process/`, `infrastructure/platform/wind-platform/src/os/windows/`, `infrastructure/platform/wind-platform/src/observability/`, `infrastructure/platform/wind-platform/src/ipc/` |
| Port implementations (persistence, providers, tool pipeline, secrets, artifacts) | `wind-adapters` | `infrastructure/adapters/wind-adapters/src/` |
| Plugin gate, MCP adapter, browser/desktop/VS Code bridges, capture | `wind-integration-host`, `wind-integration-mcp`, `wind-integration-browser`, `wind-integration-desktop`, `wind-integration-vscode`, `wind-capture` | `integrations/`, `features/` |
| Context assembly, evidence, planner, pack, working set | `wind-context` | `agent/context/wind-context/src/` |
| Memory collection, retrieval, lessons, invalidation | `wind-memory` | `agent/memory/wind-memory/src/` |
| Skills manifest, resolver, registry, generation | `wind-skills` | `agent/skills/wind-skills/src/` |

## 2. The invariants

1. Rust Core is the sole execution authority.
2. Python Intelligence is advisory only.
3. Session is the durable execution boundary.
4. Turn is the atomic conversational execution boundary.
5. Task is the schedulable unit of work.
6. Agent is an execution actor, not persistence authority.
7. Every agent belongs to exactly one session.
8. Every agent run has an immutable workspace authority.
9. Workspace authority is resolved exactly once per execution scope.
10. Request body cannot override resolved workspace authority.
11. Query parameters cannot override resolved workspace authority.
12. Headers cannot override resolved workspace authority.
13. Python cannot override workspace authority.
14. Every mutating tool call passes the Policy Engine.
15. Policy Engine never executes tools.
16. Approval Engine never executes tools.
17. Sandbox never decides authorization.
18. Tool Executor executes only pre-authorized operations.
19. Python never executes agent tools directly.
20. Python never owns provider credentials.
21. Agent Runtime never owns provider credentials.
22. Provider secrets remain behind Model Gateway / Secret Store.
23. Agent Runtime never calls the provider SDK directly.
24. Python Intelligence never calls provider APIs on behalf of the authoritative runtime.
25. Model Gateway never executes tools.
26. Provider-specific request fields are schema validated.
27. Arbitrary provider passthrough fields are forbidden by default.
28. Model fallback is allowed only before visible stream commitment.
29. Provider streams are never stitched after the first visible token.
30. SQLite is authoritative for structured durable state.
31. Filesystem is authoritative for large binary payloads.
32. SQLite stores paths, hashes and metadata for filesystem artifacts.
33. SQLite WAL mode is enabled.
34. Foreign key enforcement is enabled.
35. Durable writes are transactional.
36. Artifact filesystem writes use atomic rename.
37. Every durable mutation supports idempotency.
38. Events are append-only.
39. Event sequence is monotonic per session.
40. Snapshots are derived state.
41. Recovery can reconstruct authoritative state without Python memory.
42. Python worker failure cannot destroy session state.
43. Python worker failure cannot corrupt tool execution.
44. Python workers may be restarted independently.
45. Python outputs are validated before use.
46. Python-generated plans are non-authoritative until accepted by Rust.
47. Python-generated model recommendations are non-authoritative.
48. Memory candidates are non-authoritative until the retrieval and authority path accepts them.
49. Child agent authority cannot exceed parent delegated authority.
50. Child budget cannot exceed delegated budget.
51. Recursive delegation has an explicit maximum depth.
52. Agent concurrency has explicit limits.
53. Tool concurrency has explicit limits.
54. Model concurrency has explicit limits.
55. Python intelligence concurrency has explicit limits.
56. Parallel coding agents use workspace isolation.
57. Git worktrees are the default isolation mechanism for parallel mutating agents.
58. A task cannot become COMPLETED before verification passes.
59. Verification failure triggers repair, replan, escalation or failure.
60. External side effects are audited.
61. Tool call IDs are unique.
62. Every ToolResult references exactly one ToolCall.
63. Every approval references a concrete operation.
64. Approval scope cannot silently expand.
65. Secrets never enter standard event payloads.
66. Logs redact credentials automatically.
67. MCP tools use the same policy pipeline as native tools.
68. Plugin tools use the same policy pipeline as native tools.
69. Browser actions use the same authority model as tools.
70. Desktop actions use an explicit UI-action policy.
71. Recording cannot bypass desktop automation policy.
72. Cancellation propagates parent → child unless explicitly detached.
73. Parent completion waits for the child resolution policy.
74. Detached agents remain durable and observable.
75. Lease ownership uses fencing tokens.
76. Expired local leases can be recovered safely.
77. Restart must not duplicate external side effects.
78. Tool side effects must expose idempotency metadata where possible.
79. Context compaction cannot mutate authoritative state.
80. Memory cannot grant permissions.
81. Model output cannot grant permissions.
82. Python output cannot grant permissions.
83. Skills cannot grant permissions.
84. Plugins cannot expand authority without explicit configuration.
85. The plugin gate and every lifecycle callback cannot bypass the Policy Engine.
86. Provider adapters translate transport semantics only.
87. Canonical request/response types belong to Wind, not to a provider.
88. SQLite implementation never leaks into Domain.
89. Filesystem paths are canonicalized before authorization.
90. Symlink / reparse traversal is checked before filesystem mutation.
91. Process spawning is controlled by Rust.
92. Process cleanup is guaranteed on cancellation.
93. Child processes cannot survive session cancellation unless explicitly detached.
94. Out-of-process worker lifecycle is owned by Rust.
95. Worker protocol version must match the Rust protocol version.
96. IPC messages are schema validated.
97. IPC timeouts are bounded.
98. Worker stdout protocol and logs use separate channels.
99. Recovery events are persisted.
100. Rust Core remains operational when Python Intelligence is unavailable.

## 3. Where each cluster is enforced

| Invariants | Enforcement |
|---|---|
| 3, 4, 9, 33–41, 99 | `infrastructure/platform/wind-platform/src/database/`, `infrastructure/adapters/wind-adapters/src/persistence/`, `runtime/wind-runtime/tests/durable_runtime.rs` |
| 5–8, 49–57, 72–78 | `agent/wind-agent/src/scheduler/`, `agent/wind-agent/src/tasks/`, `runtime/workspace/wind-workspace/src/resources/`, `tests/system/delegation/task_dag.rs` |
| 9–13, 89, 90 | `runtime/workspace/wind-workspace/src/authority.rs`, `runtime/workspace/wind-workspace/src/path.rs`, `runtime/workspace/wind-workspace/tests/path_authority.rs` |
| 14–18, 60–64, 67, 68, 70, 71, 85 | `runtime/security/wind-security/src/`, `infrastructure/adapters/wind-adapters/src/tools/pipeline/`, `infrastructure/adapters/wind-adapters/tests/tool_pipeline.rs`, `infrastructure/adapters/wind-adapters/tests/approval_flow.rs`, `infrastructure/adapters/wind-adapters/tests/verification.rs` |
| 20–29, 86, 87 | `services/router/wind-model/`, `services/router/wind-model/tests/model_contract.rs`, `services/router/wind-model/tests/stream_invariants.rs`, `services/router/wind-model/tests/model_access_policy.rs`, `services/router/wind-model/tests/provider_reliability.rs`, `infrastructure/adapters/wind-adapters/src/providers/` |
| 30–32, 36 | `infrastructure/platform/wind-platform/src/filesystem/atomic.rs`, `infrastructure/adapters/wind-adapters/src/filesystem/artifacts.rs` |
| 58, 59 | `agent/wind-agent/src/verification/`, `infrastructure/adapters/wind-adapters/tests/p21_closed_loop.rs` |
| 65, 66 | `infrastructure/platform/wind-platform/src/observability/redact.rs`, `runtime/security/wind-security/tests/credential_masking.rs` |
| 69, 70, 71 | `features/desktop-control/`, `features/browser/`, `features/recording/` |
| 79–83 | `agent/context/wind-context/`, `agent/memory/wind-memory/`, `agent/skills/wind-skills/` |
| 84, 85 | `integrations/host/wind-integration-host/src/gate.rs`, `integrations/host/wind-integration-host/src/launcher.rs`, `integrations/host/wind-integration-host/src/plugin.rs` |
| 91–93 | `infrastructure/platform/wind-platform/src/process/`, `infrastructure/platform/wind-platform/src/os/windows/job.rs`, `spikes/SP-02-process-tree/evidence/run.json` |
| 94–98 | `infrastructure/platform/wind-platform/src/ipc/`, `python/protocol_fixture/`, `spikes/SP-05-ipc/evidence/run.json` |
| 88 and the dependency rules | `cargo test -p wind-architecture-tests --no-fail-fast`, `apps/cli/src/deps.rs` |

## 4. Adding an invariant

1. Append a new number at the end of §2; never renumber an existing one.
2. Add a row to `docs/architecture/invariant-traceability.md` with owner, phase,
   verification type, proposed case id and evidence path.
3. Leave the status `planned` until real evidence exists.
4. Add the enforcing file to the table in §3 and a test that fails when the rule
   is broken.
