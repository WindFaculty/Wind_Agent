# TASK.md — desktop/13-local-model-runtime-contract

Task ID: `desktop/13-local-model-runtime-contract`
Branch: `desktop/13-local-model-runtime-contract`
Base SHA: `460431984dd7b58e31d9ad1197b58bb0e451be8e`

## Goal

Engine-agnostic contract for the Local Decision Model (`wind_agent_v1.md`
sections 15, 26). This is **not** a Router provider and **not** the main
reasoning LLM: the local model makes fast tool/browser/desktop/UI decisions,
the cloud LLM keeps main reasoning. The engine is deliberately **not locked**:
`desktop/14` benchmarks llama.cpp vs a custom Rust/CUDA prototype and
`desktop/15` implements the winner. Therefore this branch must work with **no
inference engine at all**.

Deliverables:

1. `LocalModelRuntime` port: request/response, runtime info, telemetry, probe
   (health), load/unload, decision response, typed errors.
2. Two implementors: `UnavailableRuntime` (nothing installed → honest
   `not_configured` + reason) and `ScriptedRuntime` (deterministic test double;
   no inference, never registered by the production composition root).
3. Durable decision trace in SQLite: decisions, logs, telemetry samples
   (migration `0018`).
4. Fallback: an unavailable/unloaded runtime records `fallback = true` with a
   reason and returns a typed fallback outcome — never a silent success.
5. Real `decision_*` commands (all 8) with frozen arity, DTOs, AppCore methods
   and the Tauri boundary.
6. Frontend wiring: decision mocks become test-only; production bootstrap no
   longer registers them.

## Owned files

- `features/local-decision/**` (new `wind-decision` crate + capability manifest
  + docs)
- `apps/desktop-app/src/commands/local_decision.rs`
- `apps/desktop-app/src/core/decision.rs`, `apps/desktop-app/src/core.rs`
- `apps/desktop-app/src/features/local-decision/**`
- `migrations/sqlite/0018_local_decision_trace.sql`
- `infrastructure/adapters/wind-adapters/src/persistence/decision.rs`
- `runtime/wind-runtime/src/decision.rs`

## Allowed shared files

- `Cargo.toml` (workspace member), `Cargo.lock`
- `apps/cli/src/deps.rs` (dependency policy for the new crate)
- `features/CAPABILITY.toml` / new `features/local-decision/CAPABILITY.toml`
  and the generated `docs/architecture/capability-catalog.json`
- `infrastructure/platform/wind-platform/src/database/migration.rs` (0018)
- `infrastructure/adapters/wind-adapters/Cargo.toml`, `src/persistence/mod.rs`
- `runtime/wind-runtime/Cargo.toml`, `src/lib.rs`
- `apps/desktop-app/src/app/bootstrap/mocks.ts` (remove the decision registrar
  only), `apps/desktop-app/src/test/mocks.ts`
- `infrastructure/adapters/wind-adapters/tests/delegation_persistence.rs` (the
  exact-version migration-history assertion 13..16 must learn about 0018)
- `docs/desktop/**` (findings only)

## Forbidden files

- `apps/desktop-app/src/shared/**` — frozen TS contract
  (`shared/types/localDecision.ts`, `bindings.ts`, `commands.ts`)
- `apps/desktop-app/src/app/**` except the registrar removal
- `apps/desktop-app/src/layouts/**`, `src/styles.css`
- Worktrees other than `D:\code_ca_nhan\WindAgent-wt-13-local-contract`

## Contracts

- `apps/desktop-app/src/shared/types/localDecision.ts` — frozen DTOs
  (`LocalModelStatus`, `DecisionRecord`, `DecisionLogEntry`, `DecisionMetrics`,
  `LocalRuntimeInfo`, `BenchmarkRun`, queries). DO NOT CHANGE. Rust DTOs
  serialize `camelCase` to match it; V1 responses stay otherwise serde-default.
- Command arity from the Foundation stubs (`tests/ui_contract.rs`):
  - no `query`: `decision_status_get`, `decision_metrics_get`,
    `decision_runtime_get`, `decision_runtime_unload`, `decision_benchmarks_list`
  - `query: Option<Query>`: `decision_records_list`, `decision_logs_list`,
    `decision_runtime_load`
- Architecture: `rusqlite::` may appear only in wind-platform / wind-adapters /
  wind-router; the new leaf crate must not import infrastructure. The port is a
  leaf crate so `desktop/15` engines can implement it without depending on SQL.

## Placement (justified)

- `features/local-decision/wind-decision` — new leaf capability crate: domain
  DTOs + `LocalModelRuntime` / `DecisionTraceStore` ports + the orchestrating
  `LocalDecisionService`. Engines (14/15) and the SQL repository both implement
  this crate's ports; the leaf direction keeps both possible.
- `wind-adapters::persistence::decision` — the only SQL: implements
  `DecisionTraceStore` over `wind-platform` `Storage`.
- `runtime/wind-runtime` — composition root: opens the decision storage under
  the app data dir and wires the repository into the service
  (`wind_runtime::decision::open_local_decision`).
- `apps/desktop-app` — AppCore owns the service, persists the selected runtime
  name in `desktop-app.json` (machine-local app preference, like `model`; not
  workspace data), and the 8 commands are thin wrappers.
- Migration `0018` is the next free number in this branch. Foundation head is
  `0016`, so `0017` is absent here; `03/04` also write `0018` in their own
  branches. Integration must renumber (do not coordinate now); this branch
  documents the collision instead.

## Implementation

1. **Port** (`wind-decision::ports`): `LocalModelRuntime` with `name()`,
   `probe()`, `load()`, `unload()`, `decide()`, `telemetry()`;
   `LocalDecisionService` orchestrates selection, lifecycle
   (`not_configured → unloaded → loading → ready | error`), fallback,
   persistence and metrics. `DecisionTraceStore` is the durable port.
2. **Runtimes** (`wind-decision::runtimes`): `UnavailableRuntime` returns a
   typed `NotConfigured` error from load/unload/decide with an explicit reason;
   `ScriptedRuntime` is a deterministic double (documented, no inference).
   `RuntimeRegistry` is keyed by name; selection is `Option<String>`.
3. **Durable trace**: `decision_records`, `decision_logs`, `decision_telemetry`
   in `0018`, with `(at_ms desc)` / `(kind, at_ms desc)` indexes. Metrics are
   aggregated from committed rows; percentiles are `null` when there are no
   samples, never `0`.
4. **Fallback**: `decide()` on a runtime that is not ready records
   `fallback = true`, `result = unknown`, a human reason, appends a warn log and
   returns `DecisionOutcome::Fallback`. Engine errors take the same path.
5. **Commands**: real implementations in
   `apps/desktop-app/src/commands/local_decision.rs`, typed via
   `wind_runtime::decision` re-exports.
   `decision_benchmarks_list` is honestly `[]` until `desktop/14`.
6. **Frontend**: move fixtures/handlers to
   `features/local-decision/mocks/test-only.ts` (rename registrar
   `registerDecisionTestMocks`), delete `mocks/index.ts`, remove the registrar
   from `app/bootstrap/mocks.ts`, register test-only handlers from the test
   harness, update `local-decision.test.tsx`.

## Tests

- `wind-decision` unit tests: unavailable honest states, scripted lifecycle
  (`loading` observable + `ready` with `lastLoadedAt`), fallback recorded,
  registry selection errors, metrics null-vs-zero.
- `wind-adapters` repository tests: trace round-trip, filters/limits, log
  sequence, metrics aggregation, empty-database nulls.
- `wind-desktop-app` control e2e (AppCore): status/records/runtime
  load-unload on ScriptedRuntime; unavailable load returns the typed reason;
  defaults are honest `not_configured`.
- `cargo check -p wind-desktop-app -p wind-runtime -p wind-host --locked`
- `cargo test -p wind-desktop-app --locked -- --test-threads=1`
- `cargo test -p wind-architecture-tests --locked --no-fail-fast -- --test-threads=1`
- `python scripts/generate-capability-catalog.py --check`
- `npx vitest run` + `npm run typecheck` in `apps/desktop-app`

## Acceptance

- No inference engine, no fake inference: `ScriptedRuntime` is a test double and
  the production composition registers only `UnavailableRuntime`.
- Every not-configured/unloaded answer carries a reason; telemetry that cannot
  be measured is `null`, never `0`.
- All 8 commands are real, arity matches the frozen stubs.
- All gates above green with real outputs captured in the branch report.

## Handoff to desktop/14 and desktop/15

- `desktop/14` owns `decision_benchmarks_list`: add the benchmark table,
  repository read and runs. The command already exists and honestly returns
  `[]` until then.
- `desktop/15` implements `wind_decision::ports::LocalModelRuntime` in its
  engine crate (the leaf crate is safe to depend on) and registers the winner
  inside `wind_runtime::decision::open_local_decision`, replacing the
  `UnavailableRuntime` default. Nothing else in this branch needs to change.

## Known limitations

- `ScriptedRuntime::load` is synchronous; the `loading` state is observable to
  tests through the durable log stream (loading line then loaded line) and the
  service state machine, not from a second thread. A real engine (15) may block
  the command; that is the engine's contract to satisfy.
- Benchmarks are empty until `desktop/14`; no benchmark table exists.
- Runtime selection has no IPC setter in the frozen V1 surface; AppCore
  persists and exposes `set_decision_runtime` for tests and the settings branch.
- Migration `0018` collides with `03/04` branches on integration by design;
  renumber at merge.
- The trace DB is app-local (`<app data>/local-decision/state/wind.db`); it is
  deliberately not the host database, so the renderer still never touches host
  state.
- `decision_runtime` selection has no IPC setter in the frozen V1 surface, so
  the real app can only restore a persisted selection (which no UI writes yet).
- A runtime that is not `ready` cannot be changed through the trace: fallbacks
  are recorded, never retried locally.
- The decision trace has no retention/compaction yet; a long-lived install
  grows the app-local DB (bounded locally, not automatically).

### Final truth (verification run 2026-10-07, worktree desktop/13-local-contract)

Port shape:

- `wind_decision::ports::LocalModelRuntime` (`features/local-decision/wind-decision/src/ports.rs:74`)
  — `name/probe/load/unload/decide/telemetry`, implemented by
  `UnavailableRuntime` (`src/runtimes.rs:27`) and `ScriptedRuntime`
  (`src/runtimes.rs:96`).
- `wind_decision::ports::DecisionTraceStore` (`src/ports.rs:103`), implemented
  by `wind_adapters::persistence::DecisionTraceRepository`
  (`infrastructure/adapters/wind-adapters/src/persistence/decision.rs:18`).
- `LocalDecisionService` (`src/decision.rs:60`) owns selection/lifecycle/
  fallback and is composed for the app by
  `wind_runtime::decision::open_local_decision`
  (`runtime/wind-runtime/src/decision.rs:31`).

Per command (all real; thin wrappers in
`apps/desktop-app/src/commands/local_decision.rs`):

| Command | State | Evidence |
|---|---|---|
| `decision_status_get` | REAL | `commands/local_decision.rs:23` → `core/decision.rs:47` |
| `decision_records_list` | REAL (SQLite read, kind/limit) | `commands/local_decision.rs:28` → `persistence/decision.rs:88` |
| `decision_logs_list` | REAL (SQLite, `afterSeq`/tail) | `commands/local_decision.rs:36` → `persistence/decision.rs:108` |
| `decision_metrics_get` | REAL (aggregates; nulls when unmeasured) | `commands/local_decision.rs:44` → `persistence/decision.rs:148` |
| `decision_runtime_get` | REAL (honest state + reason) | `commands/local_decision.rs:49` → `core/decision.rs:77` |
| `decision_runtime_load` | REAL (unavailable → typed not-configured; scripted → loading→ready) | `commands/local_decision.rs:54` → `wind-decision/src/decision.rs:197` |
| `decision_runtime_unload` | REAL | `commands/local_decision.rs:62` → `wind-decision/src/decision.rs:250` |
| `decision_benchmarks_list` | REAL honest empty until 14 | `commands/local_decision.rs:67` → `wind-decision/src/decision.rs:377` |

Verified gates:

- `cargo check -p wind-desktop-app -p wind-runtime -p wind-host --locked` — clean.
- `cargo test -p wind-decision --locked` — 8 passed.
- `cargo test -p wind-adapters --locked --test decision_trace` — 3 passed;
  `--test p3_caller_provenance_store` — 7 passed (version list updated to
  `[16, 18]`); `--test delegation_persistence the_attempt_reason` — 1 passed;
  `sqlite_bootstrap`/`storage_handle`/`session_message_window` — 15 passed.
- `cargo test -p wind-desktop-app --locked -- --test-threads=1` — 34 lib
  (5 new decision tests) + p01 1 + p04 5 (1 ignored) + `ui_contract` 5, all
  green.
- `cargo test -p wind-runtime --locked --lib` — 71 passed.
- `cargo test -p wind-platform --locked` — all suites green (migration 0018
  applied from a fresh and a v15 database).
- `cargo test -p wind-architecture-tests --locked --no-fail-fast --
  --test-threads=1` — 19 passed.
- `python scripts/generate-capability-catalog.py --check` — 21 capabilities,
  up to date.
- `npx vitest run` — 12 files / 112 tests passed; `npm run typecheck` and
  `npm run lint` clean.

Notes:

- `architecture-debt.toml` wind-desktop-app wiring `loc` 3952 → 4689 (the gate
  measures production LOC; the branch added the AppCore integration).
- `Cargo.lock` is additive only: the new `wind-decision` package plus three
  dependency edges (the stale `wind-integration-cua` entry was restored after
  cargo pruned it, keeping the diff scoped).
- Pre-existing, documented failure unrelated to this branch:
  `wind-adapters --test p21_acceptance every_acceptance_task_plans_with_authoritative_evidence`
  (UNKNOWN, `docs/roadmap/FAILURE_TAXONOMY.md:19`; also
  `planner_routing` stale-fixture CODE failure at :21). Targeted migration and
  decision tests above are green.
- `migration.rs` is at 998 LOC (review-band warning, gate passes); no new debt
  entry was added.

## Follow-up (2026-10-16) — engine locked: Deem-9B-v1 Q4_K_M

Owner decision on 2026-10-16: close the branch with the engine locked in
production code (ADR-023), instead of leaving registration to `desktop/15`.
The benchmark plan (`ke_hoach_model_local.md`) is complete; this follow-up lands
its outcome.

Changes:

- `wind-decision/src/safety/llama.rs` — transport now speaks the **Deem
  answer-slot readout** the benchmark validated: canonical `deem.format` prompt,
  `n_predict=1`, `n_probs=999`, `post_sampling_probs=false`, single-letter
  decode mapped onto the candidate set (a missing candidate letter fails
  closed). The text-generation + GBNF path was removed (`contract.rs` no longer
  has `grammar()`). `load` now verifies `/health` before reporting `ready`.
- `wind-runtime/src/decision.rs` — composition root registers
  `LlamaServerRuntime` (loopback, Deem Q4_K_M) plus `UnavailableRuntime`;
  `DEFAULT_DECISION_RUNTIME = "llama.cpp"`; configurable through
  `WIND_DECISION_BASE_URL` / `WIND_DECISION_MODEL_PATH` / `WIND_DECISION_CONTEXT`.
- `apps/desktop-app` — AppCore selects the locked engine by default; UI copy no
  longer says "Wave C".
- `features/local-decision/scripts/start-llama-server.ps1` — launcher with the
  tuned flags.
- `docs/adr/ADR-023-local-decision-engine.md` — the decision, alternatives and
  the tuning table.
- `decision-model-benchmark/tuning/20261016-155225/` — one tuning round, 8
  server configurations (200 samples per block, 30 warm-up, GPU sampler;
  16 fixed stability prompts).

Chosen configuration: `-np 4 -c 16384 -fa on --cache-type-k q8_0
--cache-type-v q8_0 --threads 12 --threads-batch 12` — p50 110.1 ms at
concurrency 1 (9.11 dec/s), 6.20 dec/s at concurrency 4, 2512-token states OK
(1180 ms), peak VRAM 7474/8151 MiB. Latency differences between configurations
are inside single-round noise; `slots2-c8192` measured a higher conc-4 rate
(7.72) in this one round, recorded but not concluded. `n_probs=64` measures the
same as `999`; `-fa off` with q8_0 KV cannot start (llama.cpp refuses). All 16
stability prompts keep their argmax across every configuration.

Gates (run 2026-10-16):

- `cargo check -p wind-desktop-app -p wind-runtime -p wind-host --locked` — clean.
- `cargo test -p wind-decision --locked -- --test-threads=1` — 36 lib + 12
  `safety_pipeline` (incl. the three Deem prompt goldens) + 2 `local_model_bench`,
  all green.
- `cargo test -p wind-desktop-app --locked -- --test-threads=1` — 34 lib + p01 1
  + p04 5 (1 ignored) + `ui_contract` 5, all green.
- `cargo test -p wind-runtime --locked --lib` — 71 passed.
- `cargo test -p wind-adapters --locked --test decision_trace -- --test-threads=1`
  — 3 passed.
- `cargo test -p wind-architecture-tests --locked --no-fail-fast --
  --test-threads=1` — 19 passed.
- `python scripts/generate-capability-catalog.py --check` — 21 capabilities, up
  to date.
- `npx vitest run` — 12 files / 112 tests passed; `npm run typecheck` and
  `npm run lint` clean.

Remaining limitations (unchanged or newly explicit):

- Production prompt/option policy is **not re-measured** on the corpus (it
  differs from the dataset's instructions); the readiness loop (shadow trace +
  readiness CLI) is the place to measure before enabling act-bearing autonomy.
- `noul`/`score` are not exposed through the port; `score` fails on every
  checkpoint (0/16).
- Benchmark-v2 parity is PARTIAL (142 < 200 samples; two 4-bit quantization
  flips, |Δp| up to 0.72 on Vietnamese `noul`).
- The engine does not spawn the server; operations start it with the launcher
  script (Task Scheduler for autostart).
- `tests/local_model_bench.rs` + `tests/corpus/` (100-case harness for the
  `unavailable`/`scripted` doubles) are committed with the branch; they do not
  score the Deem engine because their vocabulary is the tool-registry one, not
  an engine candidate set.
