# WindAgent — cây thư mục

Cây thư mục **đang thực tế** sau khi repo được chuyển lại layout capability-oriented.
Mô tả này khớp với `Cargo.toml` (`[workspace].members` = 37 crate) và với
`docs/architecture/capability-catalog.json` (20 capability), và được kiểm chứng
bằng `cargo test -p wind-architecture-tests --locked -- --test-threads=1` + `python scripts/generate-capability-catalog.py --check`.

```text
WindAgent/
├── README.md                    entry point
├── ARCHITECTURE.md              bản đồ + ownership + 8 gate (nguồn chuẩn)
├── SUPPORT_MATRIX.md            phần đã / chưa nghiệm thu thật
├── cây_thư_mục.md               file này
├── architecture-debt.toml       allowlist — debt = 0 ở 4 mục, 5 entry file-size
│
├── Cargo.toml                   workspace, 37 member
├── Cargo.lock
├── rust-toolchain.toml
├── pyproject.toml               CI gate: uv sync --locked
├── uv.lock
├── .python-version
├── .gitignore
├── .gitattributes
├── .github/workflows/ci.yml     toàn bộ CI gate
├── run_codex.ps1                script phụ (không phải CI gate)
│
# KHÔNG track (gitignore, sinh ra khi chạy)
#   target/            build cache
#   spikes/target/     build cache của workspace spikes
#   .venv/  .pytest_cache/
#   .wind/             runtime state (router.db, artifacts, backups, state, tmp…)
#   dist/              output đóng gói (wind.exe, zip, install.ps1)
#   benchmark_runs/    kết quả benchmark


# ═══════════════════════════════════════════════════════════════════════════
# APPS — binary + control plane. Chỉ compose, không chứa business logic.
# ═══════════════════════════════════════════════════════════════════════════
├── apps/
│   ├── cli/                     wind — thin CLI + `deps`/`schema` checker
│   │   ├── src/
│   │   │   ├── commands/        18 file: chat chat_ui run_control session control
│   │   │   │                   router router_progress deps schema tooling config
│   │   │   │                   auth backup artifact debug doctor setup + mod.rs
│   │   │   ├── deps/            debt.rs
│   │   │   ├── bin/wind-crash-helper.rs
│   │   │   └── deps.rs  lib.rs  main.rs  runtime_support.rs  workspace.rs
│   ├── host/                    wind-host — giữ durable runtime, phục vụ named pipe
│   │   ├── CAPABILITY.toml
│   │   └── src/  args.rs  lib.rs  main.rs  + bin/wind-tree-helper.rs
│   ├── supervisor/              wind-supervisor — lifecycle, promotion, rollback
│   │   ├── CAPABILITY.toml
│   │   └── src/  14 .rs phẳng: args baseline bootstrap bundle health holdout
│   │              promotion recovery releases rollback runbook updates lib main
│   ├── desktop/                 wind-desktop — view model + CLI, KHÔNG phải renderer
│   │   ├── CAPABILITY.toml
│   │   └── src/
│   │       ├── features/        beta_lab  memory  recording  skills
│   │       │                    (4 module struct KHÔNG có producer — xem
│   │       │                     docs/architecture/desktop-renderers.md)
│   │       └── 13 .rs: mission runs settings shell plane reconnect onboarding
│   │                    delegation deliverable integrations testing lib main
│   └── desktop-app/             wind-desktop-app — Tauri v2, RENDERER THẬT SỰ SHIP
│       ├── tauri.conf.json  tauri.package.conf.json  build.rs
│       ├── package.json  package-lock.json  tsconfig.json  vite.config.ts  .nvmrc
│       ├── index.html          # Vite entry, nạp /src/main.tsx
│       ├── capabilities/default.json
│       ├── gen/  icons/
│       ├── src/
│       │   ├── core.rs + core/ (8 .rs: AppCore, view model dùng thật)
│       │   ├── main.rs         # Tauri command
│       │   ├── panels/         MissionPanel RunPanel SettingsPanel SetupPanel TasksPanel
│       │   ├── components/ lib/  (React 19 + TS)
│       │   └── App.tsx  bindings.ts  commands.ts  main.tsx  styles.css
│       ├── ui/                 KHÔNG tồn tại — bị xoá ở ADR-021
│       └── binaries/            KHÔNG tồn tại; .gitignore wind-host-*, wind-router-*


# ═══════════════════════════════════════════════════════════════════════════
# CORE — pure domain. Không SQLite / reqwest / OS API (gate forbidden_imports).
# ═══════════════════════════════════════════════════════════════════════════
├── core/
│   ├── kernel/
│   │   ├── CAPABILITY.toml      id = kernel
│   │   └── wind-kernel/         ID, error taxonomy, time, cancellation, event, macros
│   └── protocol/
│       ├── CAPABILITY.toml      id = protocol
│       └── wind-protocol/       command/event/control/receipt envelope + schema + version
│                                 8 .rs: command control error event lib receipt schema version


# ═══════════════════════════════════════════════════════════════════════════
# RUNTIME — application + execution authority
# ═══════════════════════════════════════════════════════════════════════════
├── runtime/
│   ├── CAPABILITY.toml          id = runtime
│   ├── wind-runtime/            composition root + facade + control plane
│   │   └── src/{bootstrap,composition,facade,control,application,schedule,course,diagnostics,evolution} + interrupt.rs
│   ├── execution/
│   │   ├── CAPABILITY.toml      id = execution
│   │   └── wind-tooling/        tool descriptor, call validation, lifecycle
│   │       └── src/{domain(tool tool_call tool_execution tool_result),
│   │                 execution(budget normalize_result),lifecycle(tool_state transition),
│   │                 registry(schema validate)}
│   ├── security/
│   │   ├── CAPABILITY.toml      id = security
│   │   └── wind-security/       policy, approval, grants, sandbox, execution broker
│   │       └── src/{policy,approval,grants,sandbox,broker,ports}
│   └── workspace/
│       ├── CAPABILITY.toml      id = workspace
│       └── wind-workspace/      principal, canonical root, protected path, lease
│           └── src/{ports,resources,worktrees}/ + authority.rs error.rs lib.rs path.rs rows.rs


# ═══════════════════════════════════════════════════════════════════════════
# AGENT — agent subsystem
# ═══════════════════════════════════════════════════════════════════════════
├── agent/
│   ├── CAPABILITY.toml          id = agent (wind-agent, wind-session, wind-context)
│   ├── wind-agent/              turn state, execution loop, completion, termination
│   │   └── src/{domain,execution,completion,termination,verification,cancellation,
│   │             scheduler,tasks,workers,budget,recovery,ports} + error.rs events.rs facade.rs
│   ├── session/wind-session/    session lifecycle, recovery, history, snapshot
│   │   └── src/{domain,lifecycle,history,ports,recovery}   (snapshot.rs nằm trong history/)
│   ├── context/wind-context/    instruction, history, budget, pack, planner
│   │   └── src/{instruction,history,budget,pack,planner,planning,evidence,working_set}
│   │            + agent_phase.rs  context_builder.rs
│   ├── memory/
│   │   ├── CAPABILITY.toml      id = memory
│   │   └── wind-memory/         run evidence, lesson, retrieval, invalidation
│   │       └── src/{collection,lessons,retrieval,invalidation} + error.rs
│   ├── skills/
│   │   ├── CAPABILITY.toml      id = skills
│   │   ├── wind-skills/         manifest, resolver, registry, generation
│   │   │   └── src/{manifest,resolver,registry,generation} + error.rs
│   │   └── builtin/repo-tour/1.0.0/   DATA, không phải crate
│   │       └── SKILL.md  manifest.toml  provenance.json  examples/  schemas/  tests/
│   └── evolution/
│       ├── CAPABILITY.toml      id = evolution
│       └── wind-evolution/      candidate bundle, experiment, beta activation
│           └── src/{candidates,experiments,proposals,activation} + digest.rs error.rs


# ═══════════════════════════════════════════════════════════════════════════
# SERVICES — model reliability owner
# ═══════════════════════════════════════════════════════════════════════════
├── services/
│   └── router/
│       ├── CAPABILITY.toml      id = router
│       ├── wind-model/          canonical model protocol, catalog, port, routing
│       │   └── src/{domain,application,catalog,ports,routing,streaming} + schema.rs
│       └── wind-router/         ADR-017 standalone request-lifecycle service
│           └── src/  27 .rs phẳng + 3 thư mục con: persistence/ pool/ production/


# ═══════════════════════════════════════════════════════════════════════════
# INFRASTRUCTURE — OS / DB / network / physical effect
# ═══════════════════════════════════════════════════════════════════════════
├── infrastructure/
│   ├── platform/
│   │   ├── CAPABILITY.toml      id = platform
│   │   └── wind-platform/       SQLite, fs, process, IPC, observability, OS
│   │       └── src/{database,filesystem,process,ipc,observability,os,isolation,
│   │                 launch,messaging,configuration,backup,restore} + error.rs
│   └── adapters/
│       ├── CAPABILITY.toml      id = adapters — legacy = true, split_deadline = WA03
│       └── wind-adapters/       ⚠ LEGACY GOD PACKAGE — 128 .rs (100 src/ + 28 tests/)
│           └── src/{persistence,providers,tools,agent,filesystem,intelligence,
│                     meshy,messaging,secrets} + lib.rs


# ═══════════════════════════════════════════════════════════════════════════
# INTEGRATIONS — framework (sdk / host / mcp)
# ═══════════════════════════════════════════════════════════════════════════
├── integrations/
│   ├── CAPABILITY.toml          id = integrations
│   ├── README.md
│   ├── sdk/wind-integration-sdk/    contract, handshake, receipt, catalog,
│   │                                rpc, effect, conformance, fixtures, schema, adapter
│   ├── host/wind-integration-host/  single execution gate + framed RPC
│   │                                (gate host launcher plugin process_plugin
│   │                                 rpc store transport fault)
│   └── mcp/wind-integration-mcp/    Model Context Protocol (adapter protocol fixture)


# ═══════════════════════════════════════════════════════════════════════════
# FEATURES — vertical capability người dùng thấy
# ═══════════════════════════════════════════════════════════════════════════
├── features/
│   ├── CAPABILITY.toml          id = features
│   ├── coding/                    capability area `features/coding` (id = intelligence)
│   │   ├── CAPABILITY.toml  README.md (routing table — gate kiểm tra)  ARCHITECTURE.md
│   │   ├── wind-code-intelligence/    L1 facts, L2 graph, query
│   │   │   └── src/{domain,graph,language,query,ranking,snapshot}
│   │   └── wind-integration-vscode/   + README.md  integration.toml
│   ├── browser/wind-integration-browser/          + README.md  integration.toml
│   ├── desktop-control/wind-integration-desktop/   + README.md  integration.toml
│   ├── recording/wind-capture/     + README.md  ARCHITECTURE.md
│   │                              + manifest.toml  compatibility.md
│   │                              src/{audio,control,encoding,media,native,segments,video,worker}
│   │                              + adapter disk fixture profile retention error
│   ├── research/wind-integration-research/        + README.md  manifest.toml  compatibility.md
│   └── film/
│       ├── unity/wind-integration-unity/          + README.md  manifest.toml  compatibility.md
│       ├── unreal/wind-integration-unreal/        + README.md  manifest.toml  compatibility.md
│       ├── blender/wind-integration-blender/      + README.md  ARCHITECTURE.md
│       └── meshy/wind-integration-meshy/          + README.md  ARCHITECTURE.md


# ═══════════════════════════════════════════════════════════════════════════
# EVALUATION — evaluator độc lập (crate ở root, không lồng 2 tầng)
# ═══════════════════════════════════════════════════════════════════════════
├── evaluation/
│   ├── CAPABILITY.toml          id = evaluation
│   ├── README.md  ARCHITECTURE.md
│   ├── wind-evaluation/         runner, task split, grading, regression
│   │   └── src/{runner,tasks,grading,regression,release}/ + error.rs
│   ├── tasks/                   DATA — 6 thư mục (evolution memory research
│   │                            skills unity unreal), mỗi thư mục task.toml + oracle.json
│   └── release/                 scenarios.toml, support-matrix.toml + README.md


# ═══════════════════════════════════════════════════════════════════════════
# TESTS
# ═══════════════════════════════════════════════════════════════════════════
├── tests/
│   ├── README.md
│   ├── architecture/            8 gate, debt = 0 ở 4 mục
│   │   ├── README.md
│   │   ├── dependency_direction.rs  forbidden_imports.rs
│   │   ├── cyclic_dependencies.rs   module_boundaries.rs
│   │   ├── public_surface.rs        file_size.rs
│   │   ├── ai_navigation.rs         contract cho .md
│   │   ├── wiring.rs                production wiring
│   │   ├── metadata.valid.json  metadata.violation.json
│   │   └── crates/wind-architecture-tests/
│   │       └── src/lib.rs
│   ├── system/                  11 suite dir + 22 file
│   │   ├── beta_isolation/  delegation/  engine_recovery/  installation/
│   │   ├── integration_gate/ memory_skills/ promotion/  recording/
│   │   ├── restore/  soak/  upgrade/
│   │   ├── p01_*.rs (3)  p02_*.rs (2)  p03_*.rs (2)  p04_*.rs (1)
│   │   └── wp01_*.rs … wp14_*.rs (14)
│   ├── acceptance/README.md     + benchmark_spec_test.ps1  p23_install_test.ps1
│   ├── contracts/README.md  config/README.md
│   └── support/
│       └── wind-fixtures/       crate — deterministic offline double (dev-only)
│           ├── src/  7 module: clock ids legacy provider tool worker workspace
│           └── tests/fixtures.rs


# ═══════════════════════════════════════════════════════════════════════════
# FIXTURES / EVIDENCE — data, không phải crate
# ═══════════════════════════════════════════════════════════════════════════
├── fixtures/                    clock crash idempotency ipc p02 provider
│                                repo-mini router_live_smoke tool worker workspace
│                                tasks-20.jsonl  + README.md
├── evidence/                    g00/ g02/ g03/  + router-live-smoke/
├── spikes/                      workspace Cargo RIÊNG (không thuộc workspace chính)
│   ├── Cargo.toml  Cargo.lock  README.md
│   ├── SP-01-sandbox/  SP-02-process-tree/  SP-03-sqlite/
│   ├── SP-04-artifact/  SP-05-ipc/  SP-06-provider/   ← 6 crate, có Cargo.toml
│   ├── SP-07-recording/evidence/run.json     ← CHỈ có evidence/, KHÔNG có Cargo.toml
│   └── target/                  gitignore
├── artifacts/                   dated evidence của từng run (không phải source)
│   ├── current-state-audit/  evidence/
│   ├── feature-validation/       product-completion/
│   └── benchmarks/                .gitignore — không track


# ═══════════════════════════════════════════════════════════════════════════
# PYTHON — protocol fixture worker (CI gate: ci-contract)
# ═══════════════════════════════════════════════════════════════════════════
├── python/
│   ├── protocol_fixture/        worker.py + README.md + __init__.py
│   └── tests/test_protocol_fixture.py


# ═══════════════════════════════════════════════════════════════════════════
# SCHEMA / MIGRATION / CONFIG
# ═══════════════════════════════════════════════════════════════════════════
├── schemas/                     7 schema + protocol-version.json + README
│   ├── examples/                7 file .valid.json phẳng
│   │   └── invalid/             4 file (negative fixture)
│   └── tests/                   conftest.py  test_contracts.py
├── migrations/sqlite/           0001_initial … 0010_control_execution_waiting_approval
│                                (10 file .sql)
├── config/                      12 file, phẳng — không chứa secret
│   ├── wind.toml (+ .example)         agents.toml
│   ├── policy.toml                     tools.toml
│   ├── providers.toml (+ .example, + .kira.toml.example)
│   ├── sandbox.toml                    logging.toml (+ .example)
│   └── test-deadlines.json


# ═══════════════════════════════════════════════════════════════════════════
# SCRIPTS — không có tools/ riêng
# ═══════════════════════════════════════════════════════════════════════════
├── scripts/
│   ├── build.ps1   test.ps1    lint.ps1     check.ps1
│   ├── check-deps.ps1  schema.ps1  acceptance.ps1  release-gate.ps1  runner.ps1
│   ├── package.ps1  package-desktop.ps1
│   ├── bootstrap.ps1  install.ps1  uninstall.ps1
│   ├── diagnose-appcontainer.ps1  run-appcontainer-diagnostics.ps1
│   ├── router-live-smoke.ps1  wa00-fault-harness.ps1
│   ├── g02-demo.ps1  g04-evidence.ps1
│   ├── generate-capability-catalog.py   → docs/architecture/capability-catalog.json
│   ├── p04-candidate-manifest.py  summarize-cargo-log.py
│   └── benchmark_kira_api.py  benchmark_kira_speed.py
│       benchmark_openrouter_speed.py  kira_agent_benchmark.py
│
│
# ═══════════════════════════════════════════════════════════════════════════
# DOCS — tên mô tả, KHÔNG đánh số
# ═══════════════════════════════════════════════════════════════════════════
├── docs/
│   ├── README.md
│   ├── 01-authority-boundary.md       02-turn-execution.md
│   ├── 03-agent-and-task-model.md     04-storage-model.md
│   ├── 05-event-model.md              06-context-architecture.md
│   ├── 07-model-gateway.md            08-tool-execution.md
│   ├── 09-workspace-authority.md      10-recovery-model.md
│   ├── 11-recording-architecture.md   12-security-boundaries.md
│   ├── 13-dependency-model.md         14-production-invariants.md
│   ├── adr/                           ADR-001 … ADR-020 (20 file)
│   ├── contracts/                     cli, commands, errors, events, idempotency,
│   │                                  identifiers, ipc-v1, state-machines (8 file)
│   ├── architecture/                  18 file .md + capability-catalog.json
│   │   └── spikes/                    SP-01 … SP-07 (7 file .md)
│   └── operations/                    development-setup, installation,
│                                      mvp-acceptance, router_configuration,
│                                      router_live_smoke,
│                                      router_migration_and_rollback (6 file)
```

---

## Ghi chú bắt buộc

### 1. Move thư mục an toàn, rename crate thì không

`apps/cli/src/deps.rs` có `const POLICIES: &[Policy]` — **38 entry, khớp 1:1 với
37 workspace member** theo `package.name`. `dependency_direction.rs` assert
`report.packages_checked == workspace_members().len()` và fail nếu một package
không có policy.

Nên:

- **Move thư mục** → an toàn. Các gate path-agnostic: `POLICIES` so theo tên crate,
  `wind-architecture-tests` + `ai_navigation.rs` dùng đường dẫn tương đối có
  khai báo rõ (phải sửa cùng khi move), `migrations/sqlite/*.sql` không lưu path.
- **Đổi tên crate** → PR riêng, sau. Đụng 11 entry `POLICIES` + `wind-protocol` + DB.

### 2. Bỏ tiền tố `wind-integration-` (PR sau, không gộp)

Sau khi move, 11 crate nằm ở `integrations/` và `features/` — tiền tố
`wind-integration-` thành noise và gây hiểu nhầm (xuất hiện ở cả
`integrations/mcp/` lẫn `features/coding/wind-integration-vscode/`).

Đề xuất: `wind-browser`, `wind-desktop-control`, `wind-vscode`, `wind-mcp`,
`wind-unity`, `wind-unreal`, `wind-blender`, `wind-research`, `wind-meshy`.
`wind-integration-sdk` / `wind-integration-host` giữ nguyên — chúng đúng là
framework, không phải feature.

### 3. Việc cần làm trước khi mở nhiều nhánh

`infrastructure/adapters/wind-adapters` = 128 file .rs (100 `src/` + 28 `tests/`),
**2 crate phụ thuộc** (`wind-runtime`, `wind-router`), `legacy = true`,
`split_deadline = "WA03"` trong `CAPABILITY.toml`.
Tách nó **trước**, nếu không mọi nhánh feature đều đụng một god-package chung.
Thứ tự: **tách god-package → mở 3–4 nhánh feature.** Không mở nhánh feature
trước khi tách, nếu không mỗi nhánh mang cả feature lẫn refactor → conflict chéo
ở các `Cargo.toml` + `path =`.

### 4. Không có `tools/`

Repo không có thư mục `tools/`. Các tool thật:

| Tool | Thực tế |
|---|---|
| capability-catalog | `scripts/generate-capability-catalog.py` → `docs/architecture/capability-catalog.json` |
| architecture-check | `cargo run -p wind-cli -- deps check` + `tests/architecture/` |
| schema-generator | `cargo run -p wind-cli -- schema check` |
| repo-doctor | `cargo run -p wind-cli -- doctor` |

Không tạo namespace `tools/` mới.

### 5. Ràng buộc tên module

`module_boundaries.rs` cấm `service`, `manager`, `helper`, `helpers`, `utils`,
`util`, `common`, `misc`, **`types`**. Mục module boundary trong
`architecture-debt.toml` rỗng, nên thêm bất kỳ tên nào trong danh sách là fail
CI.

### 6. `SP-07-recording` chưa phải crate

`spikes/SP-01..SP-06` có `Cargo.toml` (6 crate, workspace Cargo riêng của
`spikes/`). `SP-07-recording` chỉ có `evidence/run.json`. Giữ nguyên, đừng tạo
`Cargo.toml` giả.

### 7. `CAPABILITY.toml` phải tự nhất quán

`scripts/generate-capability-catalog.py` fail nếu: `root` không tồn tại, một
crate nằm ngoài `root` của nó, một crate bị 2 capability sở hữu, `dependencies`
hỏng hoặc có vòng, hay một bảng có 2 writer. Sau khi move phải chạy
`python scripts/generate-capability-catalog.py --check` (CI gate).

### 8. `apps/desktop-app/binaries/` không tồn tại

`.gitignore` có `/apps/desktop-app/binaries/wind-host-*` và `wind-router-*`, nhưng
thư mục chỉ xuất hiện sau khi `package-desktop.ps1` build Tauri. Không mô tả nó
như một phần source.

### 9. `target/` chứa worktree cũ — không phải source

`target/cua-integration-worktree/` và `target/p04r-candidate/` có layout
`capabilities/` cũ (trước khi chuyển về capability in-place). Đây là build
scratch, đã gitignore — đừng đọc layout của chúng làm chuẩn.
