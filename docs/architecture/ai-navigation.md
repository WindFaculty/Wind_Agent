# AI Navigation Contract (P01, nghiệm thu P14)

Trạng thái: chốt ở P01, nghiệm thu ở P14 (PASS — §4.1). Hợp đồng này tự chứa: layout lấy từ `Cargo.toml` (`[workspace].members`), ownership lấy từ `docs/architecture/capability-catalog.json`, gate lấy từ `tests/architecture/ai_navigation.rs`.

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
| Top-level area (first segment của path: `core`, `agent`, `runtime`, `infrastructure`, `services`, `features`, `apps`, `integrations`, `evaluation`, `tests`) | `<= 3` |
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
| Execution loop | `agent/wind-agent/src/execution/` |
| Agent stops too early / too late | `agent/wind-agent/src/termination/` |
| Empty / reasoning-only / truncated completion | `agent/wind-agent/src/completion/` |
| Verification (deterministic criteria) | `agent/wind-agent/src/verification/` |
| Retry / repair | `agent/wind-agent/src/recovery/` |
| Cancellation | `agent/wind-agent/src/cancellation/` |
| Turn state / valid transitions | `agent/wind-agent/src/domain/turn_state.rs` |
| Model interaction (port) | `agent/wind-agent/src/ports/model_port.rs` |
| Tool interaction (port) | `agent/wind-agent/src/ports/tool_port.rs` |
| Persistence/commit port (atomic CAS) | `agent/wind-agent/src/ports/turn_repository/port.rs` |
| Primitive runtime vocab (ID / error / time / cancel) | `core/kernel/wind-kernel/src/` |
| Wire envelopes (command/event/receipt) / protocol error | `core/protocol/wind-protocol/src/` |
| Committed JSON Schema artifacts | `core/protocol/wind-protocol/src/schema.rs` (+ `services/router/wind-model/src/schema.rs`) |
| Deterministic test doubles (clock/ids/provider/tool/worker/workspace) | `tests/support/wind-fixtures/src/` |
| Stream assembly / commitment | `services/router/wind-model/src/streaming/` |
| Gateway routing / retry / timeout | `services/router/wind-model/src/{routing,application}/` |
| Provider credential resolution | `services/router/wind-model/src/ports/credential_port.rs` (impl: composition root) |
| Provider adapters / response parsing | `infrastructure/adapters/wind-adapters/src/providers/` (`openrouter_*`, `infrastructure/adapters/wind-adapters/src/providers/sse.rs`, `scripted*`) |
| Session lifecycle / recovery | `agent/session/wind-session/src/recovery/` (lifecycle: `agent/session/wind-session/src/lifecycle/`, history/snapshot: `agent/session/wind-session/src/history/`) |
| Context assembly / history / instruction / evidence / working set | `agent/context/wind-context/src/{context_builder.rs,instruction,history,budget,evidence}/` (+ `agent/context/wind-context/src/working_set/`, `agent/context/wind-context/src/agent_phase.rs`) |
| Task analysis / risk / L3 architecture / retrieval plan (P18) | `agent/context/wind-context/src/planner/` (+ `infrastructure/adapters/wind-adapters/src/intelligence/architecture.rs`) |
| Context Pack / minimum sufficient context / compaction (P19) | `agent/context/wind-context/src/pack/` |
| Durable working set store / restart revalidation (P19) | `infrastructure/adapters/wind-adapters/src/agent/working_set.rs` + `migrations/sqlite/0005_working_set.sql` |
| Code intelligence index / L1 facts / L2 queries | `features/coding/wind-code-intelligence/src/` + `infrastructure/adapters/wind-adapters/src/intelligence/` |
| Python language pack / pytest mapping (P20) | `infrastructure/adapters/wind-adapters/src/intelligence/parser/python.rs` |
| Symbol / call-graph / test tools + batch reads (P20) | `infrastructure/adapters/wind-adapters/src/tools/concrete/{symbols,query,batch}.rs` |
| Verification tools / Auto-Ask-Manual policy (P20) | `infrastructure/adapters/wind-adapters/src/tools/concrete/verify.rs` + `infrastructure/adapters/wind-adapters/src/agent/verification_targets.rs` |
| Closed-loop planner: plan + evidence + mutation gate (P21) | `infrastructure/adapters/wind-adapters/src/agent/planner.rs` + `agent/wind-agent/src/ports/mutation_gate.rs` |
| Allow / ask / deny, risk, approval | `runtime/security/wind-security/src/{policy,approval}/` |
| Sandbox profile / fail-closed preflight | `runtime/security/wind-security/src/sandbox/` |
| Workspace authority / protected paths | `runtime/workspace/wind-workspace/src/{authority,path}.rs` |
| Handle-relative file access / atomic replace (TOCTOU) | `infrastructure/platform/wind-platform/src/filesystem/` |
| Tool descriptor / call validation / tool states | `runtime/execution/wind-tooling/src/{domain,registry,lifecycle}/` |
| Tool execution pipeline (authority → receipt) | `infrastructure/adapters/wind-adapters/src/tools/pipeline/` |
| SQLite mechanics / migrations / backup | `infrastructure/platform/wind-platform/src/database/` |
| Persistence repositories (rows, SQL, CAS) | `infrastructure/adapters/wind-adapters/src/persistence/<capability>/` |
| Backup / restore verification | `infrastructure/adapters/wind-adapters/src/persistence/backup.rs` |
| Event bus (post-commit fan-out) | `infrastructure/platform/wind-platform/src/messaging/` |
| Durable events / command runtime | `infrastructure/adapters/wind-adapters/src/messaging/` |
| Provider config discovery/validation | `infrastructure/platform/wind-platform/src/configuration/provider/` |
| Logging / correlation / redaction | `infrastructure/platform/wind-platform/src/observability/` |
| Tool execution mechanics / process / sandbox | `infrastructure/platform/wind-platform/src/{process,os/windows}/` |
| Composition / wiring | `runtime/wind-runtime/src/composition/` |
| Public runtime operations (clients) | `runtime/wind-runtime/src/facade/` |
| CLI parse/render | `apps/cli/` (không business logic) |

Mỗi core capability từ P03 trở đi bắt buộc có `README.md` với bảng `IF YOU NEED TO CHANGE` ở đầu và `ARCHITECTURE.md` mô tả authority + invariant.

## 3. Capability map (P13 final)

Layout target đã hoàn tất ở P13; bảng dưới là vị trí thật của từng capability.

| Capability đích | Crate / vị trí hiện tại | Phase |
|---|---|---|
| `kernel` | **`wind-kernel`** tại `core/kernel/wind-kernel` (identity/error/time/cancellation) | P02 |
| `agent` | **`wind-agent`** tại `agent/wind-agent` (ports + state machine + execution/termination/completion/verification/recovery/cancellation) | P04/P13 |
| `services/router` | **`wind-model`** tại `services/router/wind-model` (domain + catalog + routing + streaming + application + ports) | P05 |
| `runtime/execution` | **`wind-tooling`** tại `runtime/execution/wind-tooling` (domain + registry validation + execution semantics + lifecycle); pipeline/tools tại `infrastructure/adapters/wind-adapters/src/tools`, process mechanics tại `infrastructure/platform/wind-platform` | P06/P13 |
| `agent` | **`wind-session`** tại `agent/session/wind-session` (lifecycle + recovery + history + snapshots + ports) | P07/P13 |
| `agent` | **`wind-context`** tại `agent/context/wind-context` (instruction + history + budget + builder; P16 thêm `agent/context/wind-context/src/evidence/` + `agent/context/wind-context/src/working_set/` + `agent/context/wind-context/src/agent_phase.rs`; P18 thêm `agent/context/wind-context/src/planner/`: task analyzer, risk, L3 architecture, retrieval plan; P19 thêm `agent/context/wind-context/src/pack/`: Context Pack, minimum sufficient context, compaction; P21 nối planner/index vào pack qua adapter) | P08/P16/P18/P19/P21 |
| `features/coding` | **`wind-code-intelligence`** tại `features/coding/wind-code-intelligence` (domain + query + ranking + graph + snapshot + language); implementation scan/parse/index/persist tại `infrastructure/adapters/wind-adapters/src/intelligence/`, index local `.wind/intelligence/`; P20: Tree-sitter Python pack + symbol/verification tools | P17/P20 |
| `runtime/security` | **`wind-security`** tại `runtime/security/wind-security` (policy + approval + sandbox semantics + ports); Win32 probes/mechanics tại `infrastructure/platform/wind-platform` | P09/P13 |
| `runtime/workspace` | **`wind-workspace`** tại `runtime/workspace/wind-workspace` (authority + protected paths + ports); filesystem implementation tại `infrastructure/platform/wind-platform/src/filesystem/` | P09/P13 |
| `protocol` (wire) | **`wind-protocol`** tại `core/protocol/wind-protocol` (command/event/receipt envelopes, version contracts, `ContractError`, schema generator); model protocol schema tại `services/router/wind-model/src/schema.rs` | P11/P13 |
| fixtures (dev support) | **`wind-fixtures`** tại `tests/support/wind-fixtures` (deterministic doubles + fixture-only legacy vocabulary) | P11 |
| `platform/database` | **`wind-platform::database`** (bootstrap, transaction, reader, migration, ownership, paths, backup primitives, `Storage` handle) | P10 |
| `platform/messaging` | **`wind-platform::messaging`** (`EventBus`/`EventPointer`); durable event persistence tại `infrastructure/adapters/wind-adapters/src/messaging` | P10/P13 |
| `platform/configuration` | **`wind-platform::configuration`** (load → merge → validate → effective, provider config) | P13 |
| `platform/observability` | **`wind-platform::observability`** (structured logging, correlation, redaction) | P13 |
| `adapters/persistence` | **`wind-adapters::persistence`** (repository theo capability + `Sqlite*Store` implementations của core ports) | P10/P13 |
| `adapters/providers` | **`wind-adapters::providers`** (OpenRouter adapter, SSE, scripted provider) | P13 |
| `adapters/tools` | **`wind-adapters::tools`** (tool pipeline + concrete tools; P20 thêm intelligence/symbol/batch/verification tools) | P13/P20 |
| `adapters/filesystem` | **`wind-adapters::filesystem`** (artifact store) | P13 |
| `adapters/secrets` | **`wind-adapters::secrets`** (secret store adapter trên Credential Manager) | P13 |
| `adapters/agent` | **`wind-adapters::agent`** (agent runtime adapters: repository/context/events/model/sessions; P20 thêm verification target planner; P21 thêm `infrastructure/adapters/wind-adapters/src/agent/planner.rs`: closed-loop planner + mutation gate) | P13/P20/P21 |
| `runtime` | **`wind-runtime`** tại `runtime/wind-runtime` (bootstrap + composition + facades `agents`/`sessions`/`models`/`tools`/`artifacts`) | P12/P13 |
| `apps/cli` | `apps/cli` (chỉ phụ thuộc `wind-runtime`, không truy cập repository) | giữ nguyên |

P13 đã xoá toàn bộ crate compatibility bridge (`wind-domain`, `wind-contracts`,
`wind-storage`, `wind-app` và các re-export crate khác); workspace hiện còn 37
member theo `Cargo.toml`. Agent/Model/Tooling/Session/Context/Security/Workspace đều
trỏ trực tiếp tới owner — không còn lý do mở crate bridge khi sửa một capability.

## 4. AI navigation acceptance cases (đo ở P14)

Mỗi case khai báo vùng kỳ vọng. P14 đo theo budget ở §1.

| # | Prompt | Expected primary area (target) | Đường đi hiện tại (P13) | Baseline crates |
|---|---|---|---|---|
| 1 | Agent không terminate sau completion hợp lệ | `agent/wind-agent/src/completion/` + `agent/wind-agent/src/termination/` | `agent/wind-agent/src/{completion,termination}/`, `agent/wind-agent/src/execution/execution_loop.rs` (P04) | 1 |
| 2 | Agent gọi lặp cùng một tool | `agent/wind-agent/src/execution/` + `agent/wind-agent/src/termination/` | `agent/wind-agent/src/execution/{execution_loop,tool_step}.rs` (P04) | 1 |
| 3 | Reasoning stream vẫn chạy nhưng gateway timeout | `services/router/wind-model/src/streaming/` | `services/router/wind-model/src/{streaming/assembler.rs,application/attempt.rs}` (P05) | 1 |
| 4 | Provider parser bug (response sai schema) | `adapters/providers/<provider>/` | `infrastructure/adapters/wind-adapters/src/providers/openrouter_parse.rs` | 1 |
| 5 | Session recovery bug sau restart | `agent/session/wind-session/src/recovery/` | `agent/session/wind-session/src/{recovery,lifecycle,history}/` (P07); `infrastructure/platform/wind-platform/src/database` chỉ còn là persistence primitive | 1 |
| 6 | Tool chạy đúng nhưng protected file bị sửa | `runtime/security/` + `runtime/workspace/` + `infrastructure/adapters/wind-adapters/src/tools/pipeline/` | `runtime/security/wind-security/src/{policy,sandbox}/`, `runtime/workspace/wind-workspace/src/{authority,path}.rs`, `infrastructure/platform/wind-platform/src/filesystem/` (P09) | 3 |
| 7 | Sai context/history đưa vào model | `agent/context/wind-context/` | `agent/context/wind-context/src/{instruction,history,budget}/` + `agent/context/wind-context/src/context_builder.rs` (P08); agent chỉ gửi request + nhận message qua `agent/wind-agent/src/ports/context_port/mod.rs` | 1 |
| 8 | Cancelled request lại chuyển COMPLETED | `agent/wind-agent/src/cancellation/` + `agent/wind-agent/src/domain/turn_state.rs` | `agent/wind-agent/src/{cancellation,domain}/` (P04) + `infrastructure/adapters/wind-adapters/src/agent/repository.rs` (CAS) | 2 |

Baseline (P01) chưa đạt budget cho hầu hết case — đây là lý do migration. P14 là
gate nghiệm thu: case 1 phải route được chỉ từ `agent/wind-agent/README.md`,
`agent/wind-agent/src/completion/`, `agent/wind-agent/src/termination/` và
`agent/wind-agent/tests/`, không cần đọc model adapter, SQLite implementation hay
runtime composition.

### 4.1 Kết quả P14 (đo 2026-09-14)

Gate: `cargo test -p wind-architecture-tests --test ai_navigation` (5 test, PASS).
Suite kiểm tra routing target resolve (243 target), budget từng case, route từ
README của capability và case 1 không cần adapter/SQLite/runtime composition.
"Files" là navigation set của agent (README + fix + regression test); "Context"
là LOC của set đó.

**Về ngày đo của từng dòng:** dòng 1–8 là ảnh chụp đo ở P14 (2026-09-14).
Dòng 9 (`code-intelligence-index`) là case thêm vào sau đó, đo lại ngày
2026-10-03 — **hai nhóm dòng không cùng mốc**, nên đừng so sánh LOC giữa dòng 9
với dòng 1–8 như cùng một lần đo. Ngân sách thì giống nhau và áp cho cả 9:
`MAX_SUPPORTING_CAPABILITIES = 2`, `MAX_TOP_LEVEL_AREAS = 3`,
`MAX_PRIMARY_FILES = 6`, `MAX_CONTEXT_LOC = 2000`
(`tests/architecture/ai_navigation.rs:43-46`). Dòng 9 đo được primary 1,
supporting 1 (`infrastructure/adapters`), area 2 (`features`, `infrastructure`),
6 file, 1802 LOC — dưới cả bốn trần.

| # | P14 case | Prompt | Primary | Supporting | Areas | Files | Context LOC | Budget |
|---|---|---|---|---|---:|---:|---:|---|
| 1 | P14.1 | Agent không terminate sau completion hợp lệ | `agent` | 0 | 1 | 6 | 382 | PASS |
| 2 | — | Agent gọi lặp cùng một tool | `agent` | 0 | 1 | 5 | 881 | PASS |
| 3 | P14.2 | Reasoning stream chạy nhưng gateway timeout | `services/router` | 0 | 1 | 5 | 1273 | PASS |
| 4 | — | Provider parser bug (response sai schema) | `adapters` | 0 | 1 | 4 | 850 | PASS |
| 5 | — | Session recovery bug sau restart | `agent` | 1 | 2 | 5 | 433 | PASS |
| 6 | P14.4 | Tool gọi đúng nhưng protected file bị sửa | `runtime/security` | 2 | 2 | 6 | 1613 | PASS |
| 7 | — | Sai context/history đưa vào model | `agent/context` | 0 | 1 | 6 | 695 | PASS |
| 8 | P14.3 | Cancelled request lại chuyển COMPLETED | `agent` | 0 | 1 | 5 | 407 | PASS |
| 9 | — | Sửa L1/L2 index hoặc symbol extraction | `features/coding` | 1 | 2 | 6 | 1802 | PASS |

Case 1: prompt chỉ mở `agent/wind-agent/README.md` + `agent/wind-agent/src/completion/` +
`agent/wind-agent/src/termination/` + `agent/wind-agent/tests/completion.rs` (382 LOC);
`agent/wind-agent/Cargo.toml`
cũng không có `wind-adapters`/`wind-platform`/`wind-runtime`/`rusqlite`/`reqwest`
(test `agent_completion_case_never_needs_infrastructure`). Case 6 là ca duy
nhất dùng 2 supporting capability (`runtime/workspace`, `adapters`) và 2 top-level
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
tests/architecture/wiring.rs                (crate build vào release mà không gọi ở production)
```

Nợ cũ được freeze trong `architecture-debt.toml`; vi phạm mới fail ngay. P13 DONE: bốn mục dependency / forbidden import / module boundary / public surface rỗng. Mục file-size được bổ sung lại 2026-09-27 với 5 `[[file_size_debt]]` — xem `ARCHITECTURE.md` §Ownership. P14 DONE: cả 9 acceptance case đạt budget (§4.1); `tests/architecture/ai_navigation.rs` giữ contract này không drift.

`remove_by_phase` trên mỗi entry là **deadline danh nghĩa, không có machine-check**: schema chỉ validate chuỗi khác rỗng có dạng `P00`–`P15` (`apps/cli/src/deps/debt.rs:183-193`), không test nào so nó với trạng thái hiện tại. Hạn thật là text `reason`.
