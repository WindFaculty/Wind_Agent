# WindAgent — architecture map

Bản đồ workspace đang checkout: ai sở hữu cái gì, và gate nào bảo vệ. Đây là
tài liệu định hướng ngắn cho người và coding agent.

Đọc file này trước, rồi mở `README.md` (bảng routing) + `ARCHITECTURE.md` +
`CAPABILITY.toml` của đúng owner mà bạn sắp sửa. Phạm vi hỗ trợ của bản hiện tại nằm ở
[`SUPPORT_MATRIX.md`](SUPPORT_MATRIX.md). Normative contract của sản phẩm được
index bởi [`docs/architecture/desktop-runtime.md`](docs/architecture/desktop-runtime.md).

Layout hiện tại chia theo capability owner, một owner cho mỗi state
machine / nhóm bảng, mechanics ở `infrastructure/platform/`.

```text
apps/
  cli/                            wind          thin CLI + deps/schema checker
  host/                           wind-host     host độc lập: giữ runtime, phục vụ control IPC
  supervisor/                     wind-supervisor  host lifecycle + release/promotion/rollback
  desktop/                        wind-desktop  control-plane contract shell: missions/runs/settings
  desktop-app/                    wind-desktop-app  Tauri v2 shell

core/
  kernel/wind-kernel/             minimal primitives (IDs, errors, time, cancel)
  protocol/wind-protocol/         wire envelope / versioned schema (command/event/control/receipt)

runtime/
  wind-runtime/                   composition root + facade + control plane
  execution/wind-tooling/         tool descriptor, call validation, lifecycle
  security/wind-security/         allow/ask/deny, approval, grant, sandbox preflight
  workspace/wind-workspace/       principal, canonical root, protected path, resource lease

agent/
  wind-agent/                     turn state, execution loop, completion, termination, verification
  session/wind-session/           session lifecycle, recovery, history, snapshots
  context/wind-context/           instruction, history, budget, planner, pack
  memory/wind-memory/             run evidence, lesson, scoped retrieval, invalidation
  skills/wind-skills/             skill manifest, resolver, registry, generation
  skills/builtin/<id>/<ver>/      DATA — gói skill tích hợp sẵn, không phải crate
  evolution/wind-evolution/       candidate bundle, experiment, beta activation, proposal

services/router/
  wind-model/                     canonical model protocol, catalog, routing, ports
  wind-router/                    standalone request-lifecycle service (ADR-017)

infrastructure/
  platform/wind-platform/         SQLite, filesystem, process, IPC, OS, observability
  adapters/wind-adapters/         LEGACY god-package: persistence/providers/tools

integrations/                     framework WA05: sdk (contract) + host (gate) + mcp
features/                         vertical capability người dùng thấy

evaluation/wind-evaluation/       evaluator độc lập: task split, grading, regression

tests/
  architecture/                   8 gate + crates/wind-architecture-tests
  system/                         system gate (11 suite dir + 22 file)
  support/wind-fixtures/          deterministic offline test doubles (dev-only)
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
- packages: `agent/skills/builtin/<skill-id>/<version>/` ships `SKILL.md`,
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
- UI: `wind-desktop::features::beta_lab` **có hợp đồng** để hiện đúng artifact và
  biến một hành động tường minh thành acceptance intent — nhưng **chưa có
  producer**: `ControlPlaneClient` (`apps/desktop/src/plane.rs:15-102`) không có
  method nào về candidate, và renderer thật (`apps/desktop-app`) không có panel
  beta. Bảo đảm "UI không thể promote giả" là có thật, vì nó nằm ở
  `wind-supervisor::promotion::promote` chứ không ở renderer. Chi tiết:
  `apps/desktop/src/features/beta_lab/mod.rs`.

Invariants: a candidate can write neither stable, the grader, secrets nor
promotion records; an accepted digest that does not match the artifact blocks
promotion; a crash leaves a deterministic last-good release and schema; running
work keeps its pin with no hot patch; a hard-gate violation rejects a benchmark
winner (WA09-T01..T06). See `docs/architecture/beta-trust-boundaries.md`.

## Ownership (một writer cho mỗi nhóm bảng)

Nguồn chuẩn là `CAPABILITY.toml` cạnh mỗi owner, kiểm chứng bằng
`python scripts/generate-capability-catalog.py --check`.

| Capability | Crate | Owns (schema) | Test command |
|---|---|---|---|
| kernel | `wind-kernel` | (không; primitive thuần) | `cargo test -p wind-kernel --locked` |
| protocol | `wind-protocol` | (không; envelope + schema) | `cargo test -p wind-protocol --locked` |
| agent | `wind-agent`, `wind-session`, `wind-context` | sessions, turns, turn_messages, tasks, task_attempts, task_specs, task_edges, task_assignments, worker_results, budget_reservations, agents, agent_runs, snapshots, events, command_idempotency, working_sets | `cargo test -p wind-agent -p wind-session -p wind-context --locked` |
| execution | `wind-tooling` | tool_operations, tool_attempts, tool_results, process_registry, file_checkpoints, verification_runs | `cargo test -p wind-tooling --locked` |
| workspace | `wind-workspace` | workspaces, principals, artifacts, artifact_orphans, resource_leases | `cargo test -p wind-workspace --locked` |
| security | `wind-security` | approval_requests, approval_decisions, resource_grants | `cargo test -p wind-security --locked` |
| memory | `wind-memory` | (không; state machine in-memory, `owned_tables = []`) | `cargo test -p wind-memory --locked` |
| skills | `wind-skills` | (không; registry in-memory, `owned_tables = []`) | `cargo test -p wind-skills --locked` |
| evolution | `wind-evolution` | (không; candidate/experiment/proposal state machine) | `cargo test -p wind-evolution --locked` |
| intelligence | `wind-code-intelligence` | (không; L1/L2 index là read model) | `cargo test -p wind-code-intelligence --locked` |
| evaluation | `wind-evaluation` | (không; task/grade/regression record) | `cargo test -p wind-evaluation --locked` |
| router | `wind-model`, `wind-router` | model_requests, model_tool_calls, model_usage (router.db) | `cargo test -p wind-model -p wind-router --locked` |
| platform | `wind-platform` | schema_versions (migration ledger) | `cargo test -p wind-platform --locked` |
| runtime | `wind-runtime` | (không; composition root) | `cargo test -p wind-runtime --locked` |
| integrations | `wind-integration-sdk`, `-host`, `-mcp` | (không; `GateStore` port, SQL binding là việc composition root) | `cargo test -p wind-integration-sdk -p wind-integration-host -p wind-integration-mcp --locked` |
| features | `wind-integration-vscode/-browser/-desktop`, `wind-capture`, `wind-integration-research`, `wind-integration-unity/-unreal/-blender/-meshy` | (không; vertical slice) | xem `features/CAPABILITY.toml` |
| desktop / host / supervisor | `wind-desktop`, `wind-host`, `wind-supervisor` | (không; binary + view) | `cargo test -p wind-desktop -p wind-host -p wind-supervisor --locked` |
| adapters | `wind-adapters` | (không; `legacy = true`, `split_deadline = WA03`) | `cargo test -p wind-adapters --locked` |

`infrastructure/adapters/wind-adapters` vẫn implement phần persistence/providers/tools
của mọi capability; nó **không** giữ business authority. Đây là crate adapter tập
trung cuối cùng còn lại và được đánh dấu `legacy` trong `CAPABILITY.toml`.

### Vì sao memory và skills không có bảng

Bản nháp trước đây ghi `memory_entries`, `evidence_links`, `skill_versions`,
`skill_installations` cho hai capability này. **Bốn tên đó không tồn tại.** Cột
`Owns (schema)` ở trên chỉ liệt kê bảng có thật trong
`migrations/sqlite/*.sql` — 36 bảng phân biệt (`control_executions` bị `CREATE`
hai lần ở `0007` và `0010`), không có bốn tên này. Cột đó **không** phủ hết 36
bảng: `integration_operations` và `integration_receipts` không xuất hiện ở dòng
nào, vì chưa xác minh được capability nào sở hữu chúng — đừng đọc bảng trên là
danh sách đầy đủ. Cả hai manifest memory và skills cũng tự nói rõ:
`agent/memory/CAPABILITY.toml:10` và `agent/skills/CAPABILITY.toml`
đều là `owned_tables = []`.

State machine của cả hai crate sống trong RAM, không có adapter nào persist nó.
Đừng đọc `owned_state_machines` trong manifest là lời hứa sẽ có bảng.

## Navigation budget (contract của gate)

Một fix bình thường đọc tối đa 1 capability chính, 2 capability hỗ trợ,
3 vùng top-level, 6 file chính và khoảng 2.000 LOC.
`tests/architecture/ai_navigation.rs` enforce điều này trên repo thật.

## 8 architecture gate

```powershell
cargo test -p wind-architecture-tests --no-fail-fast
```

| Gate | Chặn cái gì |
|---|---|
| `dependency_direction.rs` | hướng phụ thuộc theo `POLICIES` (`apps/cli/src/deps.rs`, 38 entry) |
| `forbidden_imports.rs` | core không import SQLite/reqwest/OS API |
| `cyclic_dependencies.rs` | vòng phụ thuộc |
| `module_boundaries.rs` | tên module cấm: `service manager helper(s) util(s) common misc types` |
| `file_size.rs` | ≤400 healthy · 401–700 review · 701–1000 warning · >1000 fail |
| `public_surface.rs` | glob re-export + hostile type trong public API |
| `ai_navigation.rs` | contract điều hướng cho AI: routing table + budget |
| `wiring.rs` | crate build vào release mà không member nào gọi ở production |

Con số 8 ở trên đếm từ `[[test]]` trong
`tests/architecture/crates/wind-architecture-tests/Cargo.toml` — mỗi `[[test]]`
trỏ đúng một `tests/architecture/*.rs`, và thư mục đó có đúng 8 file gate.

`architecture-debt.toml` là allowlist. Bốn mục dependency / forbidden import /
module boundary / public surface rỗng; **mục file-size có 5 `[[file_size_debt]]`**
bổ sung lại 2026-09-27. Trong đó chỉ `production.rs` là entry mà gate bắt buộc
(đo thật **1143** LOC > ngưỡng fail 1000, trần `baseline_loc = 1250`); bốn file
kia nằm dải 701–1000 mà `file_size.rs` chỉ *warn*, nên entry của chúng chỉ ghi
trần chứ không bắt buộc. Mỗi entry là trần `baseline_loc` chỉ được giảm, kèm
`remove_by_phase`.

`remove_by_phase` **không** phải deadline có machine-check. Schema chỉ kiểm nó
là `Option<String>` không rỗng và có dạng `P00`–`P15`
(`apps/cli/src/deps/debt.rs:40`, `debt.rs:183-193`). Không test nào so deadline
với trạng thái hiện tại, nên một phase trôi qua không làm gì fail. Hạn thật là
text `reason` của từng entry.

Hai con số đó đo bằng cách: 5 = đếm header `[[file_size_debt]]` trong
`architecture-debt.toml`; 1143 = số dòng `production.rs` đếm bằng `wc -l`
(cùng cách `file_size.rs` đếm, tức `str::lines()`). Con số 1130 từng ghi trong
tài liệu là cũ, đã bị thay.

## Catalog

`CAPABILITY.toml` (mỗi owner một file) là hợp đồng máy đọc được:

```toml
schema_version = 1
id = "agent"                          # capability id, duy nhất
root = "agent"                        # thư mục owner; crate phải nằm trong root này
crates = ["agent/wind-agent", "..."]  # không crate nào thuộc 2 capability
public_entrypoints = ["wind-agent"]   # crate/lib/module entrypoint
owned_tables = ["turns", "..."]       # single writer cho mỗi bảng
owned_state_machines = ["turn_state", "..."]
dependencies = ["kernel", "router"]   # capability id khác
test_commands = ["cargo test -p wind-agent --locked"]
legacy = true                         # optional: shim/legacy owner
split_deadline = "WA03"               # optional: phase gỡ bỏ
```

Regenerate + kiểm drift:

```powershell
python scripts/generate-capability-catalog.py
python scripts/generate-capability-catalog.py --check
```

`docs/architecture/capability-catalog.json` là deterministic: cùng input, cùng
byte, không timestamp. Generator fail nếu `root` không tồn tại, crate nằm ngoài
`root`, crate bị 2 capability sở hữu, `dependencies` hỏng, có vòng, hoặc một bảng
có 2 writer.
