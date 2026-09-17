# WindAgent — architecture map

Short map for humans and coding agents. Read this first, then open the owner's
`README.md` (routing table) and `ARCHITECTURE.md` (authority + invariants) and
`CAPABILITY.toml` (API, data owner, dependencies, test commands).

Layout is the WA02 target: capability-oriented owners, one owner per state
machine / table group, mechanics in `platform/`.

```text
apps/cli/                          thin CLI over the runtime facade
apps/host/                         standalone host: owns the runtime, serves control IPC (WA03)
apps/supervisor/                   host process lifecycle: bounded restart backoff (WA03)
apps/desktop/                      desktop control-plane contract shell: missions/runs/settings (WA03)
runtime/wind-runtime/              composition root + facades + control plane (contract/client/server)
kernel/wind-kernel/                minimal primitives (IDs, errors, time, cancel)
protocol/wind-protocol/            wire envelopes / versioned schema (command/event/control)

capabilities/
  agent/                           goal/session/task, orchestration, recovery
    wind-agent/                    turn state, execution loop, completion, verification
    session/wind-session/          session lifecycle, recovery, history, snapshots
  intelligence/                    index, retrieval, evidence, plan, context
    wind-code-intelligence/        L1 facts, L2 graph, deterministic queries
    context/wind-context/          instruction, history, budget, planner, pack
  execution/wind-tooling/          tool descriptors, call validation, lifecycle
  workspace/wind-workspace/        resource identity, authority, protected paths
  security/wind-security/          allow/ask/deny policy, approval, sandbox preflight

services/router/                   model contract/client/server
  wind-model/                      canonical model protocol, catalog, routing, ports
  wind-router/                     standalone request-lifecycle service (ADR-017)

platform/wind-platform/            storage, windows/process, observability, named-pipe IPC mechanics
adapters/wind-adapters/            LEGACY god-package: persistence/providers/tools
                                   (capability split tracked in WA02.P5, deadline WA03)

crates/wind-fixtures/              deterministic offline test doubles
crates/wind-architecture-tests/    architecture guardrails
tests/architecture/                dependency/import/boundary/navigation gates
```

## Control plane (WA03)

The host process owns the durable runtime; desktop and CLI are clients of the
same control plane and never own scheduling, secrets or the database.

- transport: Windows named pipe (`wind-platform::ipc`) with a current-user DACL,
  first-instance squat protection and client-process attribution;
- vocabulary: `wind-protocol::control` (`ControlRequest`/`ControlResponse`,
  method allowlist, idempotency key, snapshot watermark, event tail);
- service/client: `wind-runtime::control` (`RuntimeControl`, `ControlServer`,
  `ControlClient` + `ControlProjection`);
- lifecycle: `apps/host` (single writer, emergency stop) and `apps/supervisor`
  (bounded restart backoff/ceiling).

Invariants: a snapshot watermark plus a deduped tail never loses or replays a
transition; an expired cursor forces a resnapshot; every mutating method
requires an idempotency key; a bad peer/frame fails closed without stopping the
host.

## Ownership (single writer per table group)

| Capability | Owns (schema) | Test command |
|---|---|---|
| agent | sessions, turns, turn_messages, tasks, task_attempts, agents, agent_runs, snapshots, events, command_idempotency | `cargo test -p wind-agent -p wind-session --locked` |
| intelligence | working_sets | `cargo test -p wind-context -p wind-code-intelligence --locked` |
| execution | tool_operations, tool_attempts, tool_results, process_registry, file_checkpoints, verification_runs | `cargo test -p wind-tooling --locked` |
| workspace | workspaces, principals, artifacts, artifact_orphans | `cargo test -p wind-workspace --locked` |
| security | approval_requests, approval_decisions | `cargo test -p wind-security --locked` |
| router | model_requests, model_tool_calls, model_usage (router.db) | `cargo test -p wind-router -p wind-model --locked` |
| platform | schema_versions (migration ledger) | `cargo test -p wind-platform --locked` |

`adapters/wind-adapters` still implements the persistence/providers/tools side
of every capability; it holds no business authority. It is the only remaining
centralized adapter crate and is scheduled to split out per capability in WA03.

## Navigation budget (P14 contract)

A normal fix reads at most 1 primary capability, 2 supporting capabilities,
3 top-level areas, 6 primary files and about 2.000 LOC. `tests/architecture/
ai_navigation.rs` enforces this on the real repository.

## Catalog

`CAPABILITY.toml` (per owner) is the machine-readable contract:

```toml
schema_version = 1
id = "agent"                          # unique capability id
root = "capabilities/agent"           # owner directory
crates = ["capabilities/agent/wind-agent", "..."]
public_entrypoints = ["wind-agent"]   # crate/lib/module entrypoints
owned_tables = ["turns", "..."]       # single writer per table
owned_state_machines = ["turn_state", "..."]
dependencies = ["kernel", "router"]   # other capability ids
test_commands = ["cargo test -p wind-agent -p wind-session --locked"]
legacy = true                         # optional: shim/legacy owner
split_deadline = "WA03"               # optional: removal phase
```

Regenerate the catalog with:

```powershell
python scripts/generate-capability-catalog.py
```

`docs/architecture/capability-catalog.json` is deterministic: same inputs, same
bytes, no timestamps.
