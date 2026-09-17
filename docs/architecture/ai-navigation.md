# AI Navigation Contract (P01, nghiệm thu P14)

Trạng thái: chốt ở P01, nghiệm thu ở P14 (PASS — §4.1). Nguồn: `wind_agnet_v2.md` (P01, P14), `windagent_target_architecture.md` §30/§31/§41, `windagent_architecture_comparison_report.md` §5.20/§5.21/§5.25.

Tài liệu này là hợp đồng định vị cho coding agent. Nó trả lời câu hỏi:

```text
"Sửa lỗi này ở đâu?"
```

bằng tên capability, không bằng grep toàn repo.

## 1. Navigation budget

Một thay đổi/bug bình thường chỉ PASS nếu:

| Chỉ số | Budget |
|---|---|
| Primary capability | `<= 1` |
| Supporting capability | `<= 2` |
| Top-level area (`core`, `adapters`, `platform`, `runtime`, `apps`) | `<= 3` |
| Primary file cần sửa | `<= 6` |
| Context phải đọc | `<= ~2000 LOC` |

Định nghĩa đo (dùng cho P14 acceptance):

```text
Primary capability   = capability chứa fix
Supporting capability = capability phải đọc để hiểu port/event liên quan
Primary file          = file bị sửa trong diff của fix
Context               = primary + supporting files agent phải đọc để hiểu invariant
```

Nếu một bug bình thường bắt coding agent đọc 8 crates / 15 files / 6000 LOC thì migration chưa hoàn thành, dù compile PASS.

## 2. Routing table (target)

`IF YOU NEED TO CHANGE` → mở đúng khu vực:

| IF YOU NEED TO CHANGE | Target area |
|---|---|
| Execution loop | `capabilities/agent/wind-agent/src/execution/` |
| Agent stops too early / too late | `capabilities/agent/wind-agent/src/termination/` |
| Empty / reasoning-only / truncated completion | `capabilities/agent/wind-agent/src/completion/` |
| Verification (deterministic criteria) | `capabilities/agent/wind-agent/src/verification/` |
| Retry / repair | `capabilities/agent/wind-agent/src/recovery/` |
| Cancellation | `capabilities/agent/wind-agent/src/cancellation/` |
| Turn state / valid transitions | `capabilities/agent/wind-agent/src/domain/turn_state.rs` |
| Model interaction (port) | `capabilities/agent/wind-agent/src/ports/model_port.rs` |
| Tool interaction (port) | `capabilities/agent/wind-agent/src/ports/tool_port.rs` |
| Persistence/commit port (atomic CAS) | `capabilities/agent/wind-agent/src/ports/turn_repository.rs` |
| Primitive runtime vocab (ID / error / time / cancel) | `kernel/wind-kernel/src/` |
| Wire envelopes (command/event/receipt) / protocol error | `protocol/wind-protocol/src/` |
| Committed JSON Schema artifacts | `protocol/wind-protocol/src/schema.rs` (+ `services/router/wind-model/src/schema.rs`) |
| Deterministic test doubles (clock/ids/provider/tool/worker/workspace) | `crates/wind-fixtures/src/` |
| Stream assembly / commitment | `services/router/wind-model/src/streaming/` |
| Gateway routing / retry / timeout | `services/router/wind-model/src/{routing,application}/` |
| Provider credential resolution | `services/router/wind-model/src/ports/credential_port.rs` (impl: composition root) |
| Provider adapters / response parsing | `adapters/wind-adapters/src/providers/` (`openrouter_*`, `sse.rs`, `scripted*`) |
| Session lifecycle / recovery | `capabilities/agent/session/wind-session/src/recovery/` (lifecycle: `lifecycle/`, history/snapshot: `history/`) |
| Context assembly / history / instruction / evidence / working set | `capabilities/intelligence/context/wind-context/src/{context_builder.rs,instruction,history,budget,evidence}/` (+ `src/working_set/`, `src/agent_phase.rs`) |
| Task analysis / risk / L3 architecture / retrieval plan (P18) | `capabilities/intelligence/context/wind-context/src/planner/` (+ `adapters/wind-adapters/src/intelligence/architecture.rs`) |
| Context Pack / minimum sufficient context / compaction (P19) | `capabilities/intelligence/context/wind-context/src/pack/` |
| Durable working set store / restart revalidation (P19) | `adapters/wind-adapters/src/agent/working_set.rs` + `migrations/sqlite/0005_working_set.sql` |
| Code intelligence index / L1 facts / L2 queries | `capabilities/intelligence/wind-code-intelligence/src/` + `adapters/wind-adapters/src/intelligence/` |
| Python language pack / pytest mapping (P20) | `adapters/wind-adapters/src/intelligence/parser/python.rs` |
| Symbol / call-graph / test tools + batch reads (P20) | `adapters/wind-adapters/src/tools/concrete/{symbols,query,batch}.rs` |
| Verification tools / Auto-Ask-Manual policy (P20) | `adapters/wind-adapters/src/tools/concrete/verify.rs` + `src/agent/verification_targets.rs` |
| Closed-loop planner: plan + evidence + mutation gate (P21) | `adapters/wind-adapters/src/agent/planner.rs` + `capabilities/agent/wind-agent/src/ports/mutation_gate.rs` |
| Allow / ask / deny, risk, approval | `capabilities/security/wind-security/src/{policy,approval}/` |
| Sandbox profile / fail-closed preflight | `capabilities/security/wind-security/src/sandbox/` |
| Workspace authority / protected paths | `capabilities/workspace/wind-workspace/src/{authority,path}.rs` |
| Handle-relative file access / atomic replace (TOCTOU) | `platform/wind-platform/src/filesystem/` |
| Tool descriptor / call validation / tool states | `capabilities/execution/wind-tooling/src/{domain,registry,lifecycle}/` |
| Tool execution pipeline (authority → receipt) | `adapters/wind-adapters/src/tools/pipeline/` |
| SQLite mechanics / migrations / backup | `platform/wind-platform/src/database/` |
| Persistence repositories (rows, SQL, CAS) | `adapters/wind-adapters/src/persistence/<capability>/` |
| Backup / restore verification | `adapters/wind-adapters/src/persistence/backup.rs` |
| Event bus (post-commit fan-out) | `platform/wind-platform/src/messaging/` |
| Durable events / command runtime | `adapters/wind-adapters/src/messaging/` |
| Provider config discovery/validation | `platform/wind-platform/src/configuration/provider/` |
| Logging / correlation / redaction | `platform/wind-platform/src/observability/` |
| Tool execution mechanics / process / sandbox | `platform/wind-platform/src/{process,os/windows}/` |
| Composition / wiring | `runtime/wind-runtime/src/composition/` |
| Public runtime operations (clients) | `runtime/wind-runtime/src/facade/` |
| CLI parse/render | `apps/cli/` (không business logic) |

Mỗi core capability từ P03 trở đi bắt buộc có `README.md` với bảng `IF YOU NEED TO CHANGE` ở đầu và `ARCHITECTURE.md` mô tả authority + invariant.

## 3. Capability map (P13 final)

Layout target đã hoàn tất ở P13; bảng dưới là vị trí thật của từng capability.

| Capability đích | Crate / vị trí hiện tại | Phase |
|---|---|---|
| `kernel` | **`wind-kernel`** tại `kernel/wind-kernel` (identity/error/time/cancellation) | P02 |
| `capabilities/agent` | **`wind-agent`** tại `capabilities/agent/wind-agent` (ports + state machine + execution/termination/completion/verification/recovery/cancellation) | P04/P13 |
| `services/router` | **`wind-model`** tại `services/router/wind-model` (domain + catalog + routing + streaming + application + ports) | P05 |
| `capabilities/execution` | **`wind-tooling`** tại `capabilities/execution/wind-tooling` (domain + registry validation + execution semantics + lifecycle); pipeline/tools tại `adapters/wind-adapters/src/tools`, process mechanics tại `platform/wind-platform` | P06/P13 |
| `capabilities/agent` | **`wind-session`** tại `capabilities/agent/session/wind-session` (lifecycle + recovery + history + snapshots + ports) | P07/P13 |
| `capabilities/intelligence` | **`wind-context`** tại `capabilities/intelligence/context/wind-context` (instruction + history + budget + builder; P16 thêm `evidence/` + `working_set/` + `agent_phase.rs`; P18 thêm `planner/`: task analyzer, risk, L3 architecture, retrieval plan; P19 thêm `pack/`: Context Pack, minimum sufficient context, compaction; P21 nối planner/index vào pack qua adapter) | P08/P16/P18/P19/P21 |
| `capabilities/intelligence` | **`wind-code-intelligence`** tại `capabilities/intelligence/wind-code-intelligence` (domain + query + ranking + graph + snapshot + language); implementation scan/parse/index/persist tại `adapters/wind-adapters/src/intelligence/`, index local `.wind/intelligence/`; P20: Tree-sitter Python pack + symbol/verification tools | P17/P20 |
| `capabilities/security` | **`wind-security`** tại `capabilities/security/wind-security` (policy + approval + sandbox semantics + ports); Win32 probes/mechanics tại `platform/wind-platform` | P09/P13 |
| `capabilities/workspace` | **`wind-workspace`** tại `capabilities/workspace/wind-workspace` (authority + protected paths + ports); filesystem implementation tại `platform/wind-platform/src/filesystem/` | P09/P13 |
| `protocol` (wire) | **`wind-protocol`** tại `protocol/wind-protocol` (command/event/receipt envelopes, version contracts, `ContractError`, schema generator); model protocol schema tại `services/router/wind-model/src/schema.rs` | P11/P13 |
| fixtures (dev support) | **`wind-fixtures`** tại `crates/wind-fixtures` (deterministic doubles + fixture-only legacy vocabulary) | P11 |
| `platform/database` | **`wind-platform::database`** (bootstrap, transaction, reader, migration, ownership, paths, backup primitives, `Storage` handle) | P10 |
| `platform/messaging` | **`wind-platform::messaging`** (`EventBus`/`EventPointer`); durable event persistence tại `adapters/wind-adapters/src/messaging` | P10/P13 |
| `platform/configuration` | **`wind-platform::configuration`** (load → merge → validate → effective, provider config) | P13 |
| `platform/observability` | **`wind-platform::observability`** (structured logging, correlation, redaction) | P13 |
| `adapters/persistence` | **`wind-adapters::persistence`** (repository theo capability + `Sqlite*Store` implementations của core ports) | P10/P13 |
| `adapters/providers` | **`wind-adapters::providers`** (OpenRouter adapter, SSE, scripted provider) | P13 |
| `adapters/tools` | **`wind-adapters::tools`** (tool pipeline + concrete tools; P20 thêm intelligence/symbol/batch/verification tools) | P13/P20 |
| `adapters/filesystem` | **`wind-adapters::filesystem`** (artifact store) | P13 |
| `adapters/secrets` | **`wind-adapters::secrets`** (secret store adapter trên Credential Manager) | P13 |
| `adapters/agent` | **`wind-adapters::agent`** (agent runtime adapters: repository/context/events/model/sessions; P20 thêm verification target planner; P21 thêm `planner.rs`: closed-loop planner + mutation gate) | P13/P20/P21 |
| `runtime` | **`wind-runtime`** tại `runtime/wind-runtime` (bootstrap + composition + facades `agents`/`sessions`/`models`/`tools`/`artifacts`) | P12/P13 |
| `apps/cli` | `apps/cli` (chỉ phụ thuộc `wind-runtime`, không truy cập repository) | giữ nguyên |

P13 đã xoá toàn bộ crate compatibility bridge (`wind-domain`, `wind-contracts`,
`wind-storage`, `wind-app` và các re-export crate khác); workspace còn 15
member. Agent/Model/Tooling/Session/Context/Security/Workspace đều trỏ trực
tiếp tới owner — không còn lý do mở crate bridge khi sửa một capability.

## 4. AI navigation acceptance cases (đo ở P14)

Mỗi case khai báo vùng kỳ vọng. P14 đo theo budget ở §1.

| # | Prompt | Expected primary area (target) | Đường đi hiện tại (P13) | Baseline crates |
|---|---|---|---|---|
| 1 | Agent không terminate sau completion hợp lệ | `capabilities/agent/completion/` + `termination/` | `capabilities/agent/wind-agent/src/{completion,termination}/`, `src/execution/execution_loop.rs` (P04) | 1 |
| 2 | Agent gọi lặp cùng một tool | `capabilities/agent/execution/` + `termination/` | `capabilities/agent/wind-agent/src/execution/{execution_loop,tool_step}.rs` (P04) | 1 |
| 3 | Reasoning stream vẫn chạy nhưng gateway timeout | `services/router/streaming/` | `services/router/wind-model/src/{streaming/assembler.rs,application/attempt.rs}` (P05) | 1 |
| 4 | Provider parser bug (response sai schema) | `adapters/providers/<provider>/` | `adapters/wind-adapters/src/providers/openrouter_parse.rs` | 1 |
| 5 | Session recovery bug sau restart | `capabilities/agent/session/wind-session/src/recovery/` | `capabilities/agent/session/wind-session/src/{recovery,lifecycle,history}/` (P07); `wind-storage` chỉ còn là persistence primitive | 1 |
| 6 | Tool chạy đúng nhưng protected file bị sửa | `capabilities/security/` + `capabilities/workspace/` + `adapters/tools/filesystem/` | `capabilities/security/wind-security/src/{policy,sandbox}/`, `capabilities/workspace/wind-workspace/src/{authority,path}.rs`, `platform/wind-platform/src/filesystem/` (P09) | 3 |
| 7 | Sai context/history đưa vào model | `capabilities/intelligence/` | `capabilities/intelligence/context/wind-context/src/{instruction,history,budget,context_builder}.rs` (P08); agent chỉ gửi request + nhận message qua `capabilities/agent/wind-agent/src/ports/context_port.rs` | 1 |
| 8 | Cancelled request lại chuyển COMPLETED | `capabilities/agent/cancellation/` + `capabilities/agent/domain/turn_state.rs` | `capabilities/agent/wind-agent/src/{cancellation,domain}/` (P04) + `adapters/wind-adapters/src/agent/repository.rs` (CAS) | 2 |

Baseline (P01) chưa đạt budget cho hầu hết case — đây là lý do migration. P14 là
gate nghiệm thu: case 1 phải route được chỉ từ `capabilities/agent/wind-agent/README.md`,
`completion/`, `termination/` và `tests/`, không cần đọc model adapter, SQLite
implementation hay runtime composition.

### 4.1 Kết quả P14 (đo 2026-09-14)

Gate: `cargo test -p wind-architecture-tests --test ai_navigation` (5 test, PASS).
Suite kiểm tra routing target resolve (243 target), budget từng case, route từ
README của capability và case 1 không cần adapter/SQLite/runtime composition.
"Files" là navigation set của agent (README + fix + regression test); "Context"
là LOC của set đó.

| # | P14 case | Prompt | Primary | Supporting | Areas | Files | Context LOC | Budget |
|---|---|---|---|---|---:|---:|---:|---|
| 1 | P14.1 | Agent không terminate sau completion hợp lệ | `capabilities/agent` | 0 | 1 | 6 | 382 | PASS |
| 2 | — | Agent gọi lặp cùng một tool | `capabilities/agent` | 0 | 1 | 5 | 881 | PASS |
| 3 | P14.2 | Reasoning stream chạy nhưng gateway timeout | `services/router` | 0 | 1 | 5 | 1273 | PASS |
| 4 | — | Provider parser bug (response sai schema) | `adapters` | 0 | 1 | 4 | 850 | PASS |
| 5 | — | Session recovery bug sau restart | `capabilities/agent` | 1 | 2 | 5 | 433 | PASS |
| 6 | P14.4 | Tool gọi đúng nhưng protected file bị sửa | `capabilities/security` | 2 | 2 | 6 | 1613 | PASS |
| 7 | — | Sai context/history đưa vào model | `capabilities/intelligence` | 0 | 1 | 6 | 695 | PASS |
| 8 | P14.3 | Cancelled request lại chuyển COMPLETED | `capabilities/agent` | 0 | 1 | 5 | 407 | PASS |

Case 1: prompt chỉ mở `capabilities/agent/wind-agent/README.md` + `src/completion/` +
`src/termination/` + `tests/completion.rs` (382 LOC); `wind-agent/Cargo.toml`
cũng không có `wind-adapters`/`wind-platform`/`wind-runtime`/`rusqlite`/`reqwest`
(test `agent_completion_case_never_needs_infrastructure`). Case 6 là ca duy
nhất dùng 2 supporting capability (`capabilities/workspace`, `adapters`) và 2 top-level
area — vẫn dưới trần 2/3.

## 5. Enforcement

Hợp đồng này được giữ bởi:

```text
tests/architecture/dependency_direction.rs   (apps -> runtime -> core -> kernel)
tests/architecture/forbidden_imports.rs      (không SQLite/HTTP/Win32 trong kernel/core)
tests/architecture/cyclic_dependencies.rs    (không vòng lặp)
tests/architecture/file_size.rs              (không god-file mới)
tests/architecture/module_boundaries.rs      (không service.rs/types.rs; layer direction)
tests/architecture/public_surface.rs         (surface tường minh, không rò infra)
tests/architecture/ai_navigation.rs          (routing target resolve + budget P14)
```

Nợ cũ được freeze trong `architecture-debt.toml` (mỗi entry có `remove_by_phase`); vi phạm mới fail ngay. P13 DONE: allowlist = 0 (không còn entry). P14 DONE: cả 8 acceptance case đạt budget (§4.1); `ai_navigation.rs` giữ contract này không drift.
