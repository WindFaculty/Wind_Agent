# WindAgent — architecture map

This file maps the checked-out workspace and its existing ownership/gates. It
is not the normative product target contract. For the roadmap in `Plan_v1.md`,
the normative P00 target is indexed by
[`docs/architecture/desktop-runtime.md`](docs/architecture/desktop-runtime.md);
where a historical WA/target-v1 proposal conflicts with those contracts, use
P00 for the current product roadmap and update this map when the owning phase
changes the implementation.

Short map for humans and coding agents. Read this first, then open the owner's
`README.md` (routing table) and `ARCHITECTURE.md` (authority + invariants) and
`CAPABILITY.toml` (API, data owner, dependencies, test commands).

Layout is the WA02 target: capability-oriented owners, one owner per state
machine / table group, mechanics in `platform/`.

```text
apps/cli/                          thin CLI over the runtime facade
apps/host/                         standalone host: owns the runtime, serves control IPC (WA03)
apps/supervisor/                   host lifecycle + release/promotion/rollback authority (WA03/WA09)
apps/desktop/                      desktop control-plane contract shell: missions/runs/settings/beta lab (WA03/WA09)
runtime/wind-runtime/              composition root + facades + control plane (contract/client/server)
kernel/wind-kernel/                minimal primitives (IDs, errors, time, cancel)
protocol/wind-protocol/            wire envelopes / versioned schema (command/event/control)

integrations/                      WA05 integration SDK, host (single gate), browser/desktop/MCP adapters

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
  memory/wind-memory/              run evidence, lessons, scoped retrieval, invalidation (WA08)
  skills/wind-skills/              skill manifests, resolver, registry, generation (WA08)
  evolution/wind-evolution/        candidate bundles, experiments, beta activation, proposals (WA09)

evaluation/wind-evaluation/        independent runner, task splits, grading, regression (WA09)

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

## Delegation (WA04)

A parent agent delegates durable child tasks; the Rust scheduler decides
dispatch, lease and budget; a worker returns artifacts and evidence, and never
writes the parent terminal state.

- task graph: `wind-agent::tasks` (`TaskSpec`, `TaskEdge`, `Assignment`,
  `WorkerResult`, explicit transition table) with a `DagValidator` that rejects
  cycles, missing dependencies and depth overflow *before* scheduling;
- scheduler: `wind-agent::scheduler` (bounded fair ready queue, bounded worker
  pool, generation + CAS lease fencing, retry/replace/accept_partial/
  skip_optional/escalate/fail_parent, restart reconciliation);
- budget: `wind-agent::budget` (atomic parent -> child reservation, settle
  actual, keep the reserve when usage is unknown, idempotent retry);
- resources: `wind-workspace::resources` (canonical global identity, all-or-
  nothing leases with a fencing token, acquisition order + deadlock detection,
  capacity admission) and `wind-workspace::worktrees` (isolated worktree,
  base/conflict/test/scope integration gate);
- grants: `wind-security::grants` (checked at dispatch, revalidated before the
  effect; revocation never claims the external process stopped);
- context: `wind-context::planning` (proposal only; compaction preserves goal,
  constraints, decisions, grants, budget and pins and never elevates an
  untrusted instruction).

Invariants: a late result from a superseded generation is fenced; an
unconfirmed-dead worker keeps its occupancy until stopped; success is a claim
until integration verification completes the parent; a retry never reserves
budget twice; two writers on one canonical resource are serialized or conflict.

## Integrations (WA05)

Every app tool, MCP call, script and skill dispatches through one execution
gate; an integration adds a domain without changing orchestrator policy.

- contracts: `wind-integration-sdk` (`ToolDefinition`, `IntegrationHandshake`,
  `Receipt`, `ToolCatalog` + pinning, effect-class replay matrix, shared
  conformance harness);
- gate: `wind-integration-host` (`ExecutionGate` pipeline, `PluginRegistry`
  lazy start/crash isolation, framed RPC limits, single `IntegrationHost`
  dispatch surface);
- vertical slices: `wind-integration-browser` (untrusted page text, submit
  reconcile), `wind-integration-desktop` (accessibility first, guarded
  coordinate fallback), `wind-integration-mcp` (schema/protocol validated at
  deployment).

Invariants: an ungranted operation is denied before an adapter runs; a
crashed/timed-out/version-mismatched plugin never stops the host and never
retries blind; a lost submit response is reconciled by external id, never
re-submitted; stale coordinates are never clicked; untrusted page text never
widens a grant and secrets never reach the model; one interaction owner per
desktop lease (WA05-T01..T06).

## Memory and skills (WA08)

Memory is reference data sourced from real runs; a skill is a versioned package
that never widens a grant.

- memory: `wind-memory` (`RunEvidenceBundle` + `EvidenceCollector`, `Lesson`
  lifecycle, scoped `retrieve`, `invalidate`/`revoke_lesson`). Collection is
  idempotent, private chain-of-thought is never collected, missing data is
  `unknown`, retrieval is reference-only and a changed source invalidates the
  lessons that depended on it;
- skills: `wind-skills` (`SkillManifest`, `resolve` -> immutable `ResolvedSet`
  pins, `SkillRegistry` install/disable/rollback/revoke, `generate` -> staged
  package). A resolver failure carries the dependency path; generated code is
  staged as `awaiting-isolated-execution` for the WA09 boundary;
- packages: `skills/builtin/<skill-id>/<version>/` ships `SKILL.md`,
  `manifest.toml`, `provenance.json`, schemas, examples and tests.

Invariants: a lesson of project A never reaches project B; one success run is
only a hypothesis; a skill never auto-grants a permission; a revoked lesson or
skill is not reused (WA08-T01..T06).

## Evolution, evaluation and promotion (WA09)

A candidate is built, graded and activated in a beta zone; only an authenticated
user action, verified by the supervisor, moves a tested artifact to stable.

- trust zones: `wind-platform::isolation` (`authorize` deny-by-default access
  matrix, `ProtectedPathRegistry`, honest `IsolationProfile`, `CredentialBroker`
  with scoped/budgeted/expiring grants and non-quota-multiplying key rotation);
- candidate: `wind-evolution::candidates` (digest-addressed `CandidateBundle`,
  lifecycle `Draft -> Built -> ContractPassed -> Evaluating -> BetaReady ->
  BetaActive -> UserAccepted -> Stable` / `Rejected`), `experiments` (baseline
  comparison under one condition set, settle-once budget), `activation`
  (health-checked activation, crash-loop rollback to last-good, pinned work) and
  `proposals` (capability gaps / integration candidates);
- evaluator: `wind-evaluation` (`TaskSet` development/regression/holdout with a
  `HoldoutGuard`, fixed-condition `run_suite`, ordered `grade` with hard
  safety/correctness gates, tiered `check_regression`);
- authority: `wind-supervisor::releases`/`promotion`/`rollback`
  (`ReleaseRegistry` atomic selection, `promote` digest/identity/schema checks,
  `attempt_activation` crash recovery, `rehearse`/`rollback` with RPO/data-loss);
- UI: `wind-desktop::features::beta_lab` renders the exact artifact and turns an
  explicit action into an acceptance intent.

Invariants: a candidate can write neither stable, the grader, secrets nor
promotion records; an accepted digest that does not match the artifact blocks
promotion; a crash leaves a deterministic last-good release and schema; running
work keeps its pin with no hot patch; a hard-gate violation rejects a benchmark
winner (WA09-T01..T06). See `docs/architecture/beta-trust-boundaries.md`.

## Ownership (single writer per table group)

| Capability | Owns (schema) | Test command |
|---|---|---|
| agent | sessions, turns, turn_messages, tasks, task_attempts, task_specs, task_edges, task_assignments, worker_results, budget_reservations, agents, agent_runs, snapshots, events, command_idempotency | `cargo test -p wind-agent -p wind-session --locked` |
| intelligence | working_sets | `cargo test -p wind-context -p wind-code-intelligence --locked` |
| execution | tool_operations, tool_attempts, tool_results, process_registry, file_checkpoints, verification_runs | `cargo test -p wind-tooling --locked` |
| workspace | workspaces, principals, artifacts, artifact_orphans, resource_leases | `cargo test -p wind-workspace --locked` |
| security | approval_requests, approval_decisions, resource_grants | `cargo test -p wind-security --locked` |
| memory | memory_entries, evidence_links | `cargo test -p wind-memory --locked` |
| skills | skill_versions, skill_installations | `cargo test -p wind-skills --locked` |
| evolution | (none; candidate/experiment/proposal state machines) | `cargo test -p wind-evolution --locked` |
| evaluation | (none; independent task/grade/regression records) | `cargo test -p wind-evaluation --locked` |
| router | model_requests, model_tool_calls, model_usage (router.db) | `cargo test -p wind-router -p wind-model --locked` |
| platform | schema_versions (migration ledger) | `cargo test -p wind-platform --locked` |
| integrations | (none; `GateStore` port, SQL binding is composition-root work) | `cargo test -p wind-integration-sdk -p wind-integration-host -p wind-integration-browser -p wind-integration-desktop -p wind-integration-mcp --locked` |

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
