# AI Navigation Contract (P01)

Trạng thái: chốt ở P01. Nguồn: `wind_agnet_v2.md` (P01, P14), `windagent_target_architecture.md` §30/§31/§41, `windagent_architecture_comparison_report.md` §5.20/§5.21/§5.25.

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
| Execution loop | `core/agent/wind-agent/src/execution/` |
| Agent stops too early / too late | `core/agent/wind-agent/src/termination/` |
| Empty / reasoning-only / truncated completion | `core/agent/wind-agent/src/completion/` |
| Verification (deterministic criteria) | `core/agent/wind-agent/src/verification/` |
| Retry / repair | `core/agent/wind-agent/src/recovery/` |
| Cancellation | `core/agent/wind-agent/src/cancellation/` |
| Turn state / valid transitions | `core/agent/wind-agent/src/domain/turn_state.rs` |
| Model interaction (port) | `core/agent/wind-agent/src/ports/model_port.rs` |
| Tool interaction (port) | `core/agent/wind-agent/src/ports/tool_port.rs` |
| Persistence/commit port (atomic CAS) | `core/agent/wind-agent/src/ports/turn_repository.rs` |
| Primitive runtime vocab (ID / error / time / cancel) | `core/kernel/wind-kernel/src/` |
| Wire envelopes (command/event/receipt) / protocol error | `protocol/wind-protocol/src/` |
| Committed JSON Schema artifacts | `protocol/wind-protocol/src/schema.rs` (+ `core/model/wind-model/src/schema.rs`) |
| Deterministic test doubles (clock/ids/provider/tool/worker/workspace) | `crates/wind-fixtures/src/` |
| Stream assembly / commitment | `core/model/wind-model/src/streaming/` |
| Gateway routing / retry / timeout | `core/model/wind-model/src/{routing,application}/` |
| Provider credential resolution | `core/model/wind-model/src/ports/credential_port.rs` (impl: composition root) |
| Provider response parsing | `crates/wind-providers/src/openrouter_parse.rs` → `adapters/providers/<provider>/` từ P13 |
| Session lifecycle / recovery | `core/session/wind-session/src/recovery/` (lifecycle: `lifecycle/`, history/snapshot: `history/`) |
| Context assembly / history / instruction | `core/context/wind-context/src/{context_builder.rs,instruction,history,budget}/` |
| Allow / ask / deny, risk, approval | `core/security/wind-security/src/{policy,approval}/` |
| Sandbox profile / fail-closed preflight | `core/security/wind-security/src/sandbox/` |
| Workspace authority / protected paths | `core/workspace/wind-workspace/src/{authority,path}.rs` |
| Handle-relative file access / atomic replace (TOCTOU) | `platform/wind-platform/src/filesystem/` |
| Tool descriptor / call validation / tool states | `core/tooling/wind-tooling/src/{domain,registry,lifecycle}/` |
| Tool execution pipeline (authority → receipt) | `crates/wind-tool-runtime/src/pipeline/` (→ `adapters/tools` P13) |
| SQLite mechanics / migrations / backup | `platform/wind-platform/src/database/` |
| Persistence repositories (rows, SQL, CAS) | `adapters/wind-adapters/src/persistence/<capability>/` |
| Backup / restore verification | `adapters/wind-adapters/src/persistence/backup.rs` |
| Event bus (post-commit fan-out) | `platform/wind-platform/src/messaging/` |
| Provider config discovery/validation | `crates/wind-config/src/provider/` |
| Tool execution mechanics / process / sandbox | `platform/wind-platform/src/{process,os/windows}/` |
| Composition / wiring | `runtime/wind-runtime/src/composition/` |
| Public runtime operations (clients) | `runtime/wind-runtime/src/facade/` |
| CLI parse/render | `apps/cli/` (không business logic) |

Mỗi core capability từ P03 trở đi bắt buộc có `README.md` với bảng `IF YOU NEED TO CHANGE` ở đầu và `ARCHITECTURE.md` mô tả authority + invariant.

## 3. Capability map trong giai đoạn migration

Baseline (P01) vẫn là layout phẳng G04. Bảng dưới là đường đi tạm thời để agent định vị trước khi các phase P02–P13 hoàn tất.

| Capability đích | Crate hiện tại (baseline) | Phase chuyển |
|---|---|---|
| `core/kernel` | **`wind-kernel`** tại `core/kernel/wind-kernel` (P02 DONE; compat re-export tại `wind-domain`/`wind-contracts`) | P02 |
| `core/agent` | **`wind-agent`** tại `core/agent/wind-agent` (P04 DONE: ports + `TurnStateMachine`); compat adapter/API tại `crates/wind-agent-runtime` | P04 |
| `core/model` | **`wind-model`** tại `core/model/wind-model` (P05 DONE: domain + catalog + routing + streaming + application + ports); compat re-export tường minh tại `wind-model-gateway`, `wind-model-catalog`, `wind-contracts::{model,dto}` | P05 |
| `core/tooling` | **`wind-tooling`** tại `core/tooling/wind-tooling` (P06 DONE: domain + registry validation + execution semantics + lifecycle); pipeline/adapter và builtin tools tại `crates/wind-tool-runtime`, process mechanics tại `platform/wind-platform` | P06 |
| `core/session` | **`wind-session`** tại `core/session/wind-session` (P07 DONE: lifecycle + recovery + history + snapshots); compat re-export tường minh tại `wind-session-runtime`; composition/artifact recovery tại `wind-app` | P07 |
| `core/context` | **`wind-context`** tại `core/context/wind-context` (P08 DONE: instruction + history + budget + builder); compat re-export tường minh tại `wind-context-core`/`wind-instruction-runtime`; adapter `ContextPort` tại `crates/wind-agent-runtime/src/adapters/context.rs` | P08 |
| `core/security` | **`wind-security`** tại `core/security/wind-security` (P09 DONE: policy + approval + sandbox semantics); compat re-export tường minh tại `wind-policy`/`wind-approval`/`wind-sandbox`; Win32 probes/mechanics tại `platform/wind-platform` | P09 |
| `core/workspace` | **`wind-workspace`** tại `core/workspace/wind-workspace` (P09 DONE: authority + protected paths); filesystem implementation tại `platform/wind-platform/src/filesystem/` | P09 |
| `protocol` (wire) | **`wind-protocol`** tại `protocol/wind-protocol` (P11 DONE: command/event/receipt envelopes, `ContractError`, schema generator); model protocol schema tại `core/model/wind-model/src/schema.rs` | P11 |
| fixtures (dev support) | **`wind-fixtures`** tại `crates/wind-fixtures` (P11 DONE: deterministic doubles + fixture-only legacy vocabulary) | P11 |
| `platform/database` | **`wind-platform::database`** (P10 DONE: bootstrap, transaction, reader, migration, ownership, paths, backup primitives, `Storage` handle); compat bridge `wind-storage` | P10 |
| `platform/messaging` | **`wind-platform::messaging`** (P10 DONE: `EventBus`/`EventPointer`); durable event persistence tạm ở `wind-event-runtime` (P13) | P10 |
| `adapters/persistence` | **`wind-adapters::persistence`** (P10 DONE: repository theo capability); compat bridge `wind-storage` | P10 |
| `adapters/providers` | `wind-providers` (P05 DONE: implement `wind_model::ports::ProviderPort`, file đã tách) | P13 |
| `runtime` | **`wind-runtime`** tại `runtime/wind-runtime` (P12 DONE: bootstrap + composition + facades `agents`/`sessions`/`models`/`tools`/`artifacts`); `wind-app` chỉ còn là compatibility bridge | P12 |
| `apps/cli` | `apps/cli` (P12 DONE: chỉ phụ thuộc `wind-runtime`, không truy cập repository) | giữ nguyên |

Sau P11, `crates/wind-contracts` chỉ còn explicit re-export (không glob, không owner logic).
Agent/Model/Tooling/Session/Context/Security/Workspace đều trỏ trực tiếp tới owner; một thay đổi trong
Agent không còn lý do mở `wind-contracts`.

Sau P12, composition root là `runtime/wind-runtime` (facades `agents`/`sessions`/`models`/`tools`/`artifacts`);
`apps/cli` chỉ phụ thuộc `wind-runtime` và `crates/wind-app` chỉ còn là bridge re-export (P13 xoá).

## 4. AI navigation acceptance cases (đo ở P14)

Mỗi case khai báo vùng kỳ vọng. P14 đo theo budget ở §1.

| # | Prompt | Expected primary area (target) | Đường đi baseline (hôm nay) | Baseline crates |
|---|---|---|---|---|
| 1 | Agent không terminate sau completion hợp lệ | `core/agent/completion/` + `termination/` | `core/agent/wind-agent/src/{completion,termination}/`, `src/execution/execution_loop.rs` (P04) | 1 |
| 2 | Agent gọi lặp cùng một tool | `core/agent/execution/` + `termination/` | `core/agent/wind-agent/src/execution/{execution_loop,tool_step}.rs` (P04) | 1 |
| 3 | Reasoning stream vẫn chạy nhưng gateway timeout | `core/model/streaming/` | `core/model/wind-model/src/{streaming/assembler.rs,application/attempt.rs}` (P05) | 1 |
| 4 | Provider parser bug (response sai schema) | `adapters/providers/<provider>/` | `wind-providers/src/openrouter_parse.rs` | 1 |
| 5 | Session recovery bug sau restart | `core/session/wind-session/src/recovery/` | `core/session/wind-session/src/{recovery,lifecycle,history}/` (P07); `wind-storage` chỉ còn là persistence primitive | 1 |
| 6 | Tool chạy đúng nhưng protected file bị sửa | `core/security/` + `core/workspace/` + `adapters/tools/filesystem/` | `core/security/wind-security/src/{policy,sandbox}/`, `core/workspace/wind-workspace/src/{authority,path}.rs`, `platform/wind-platform/src/filesystem/` (P09) | 3 |
| 7 | Sai context/history đưa vào model | `core/context/` | `core/context/wind-context/src/{instruction,history,budget,context_builder}.rs` (P08); agent chỉ gửi request + nhận message qua `core/agent/wind-agent/src/ports/context_port.rs` | 1 |
| 8 | Cancelled request lại chuyển COMPLETED | `core/agent/cancellation/` + `core/agent/domain/turn_state.rs` | `core/agent/wind-agent/src/{cancellation,domain}/` (P04) + `wind-agent-runtime/src/adapters/repository.rs` (CAS) | 2 |

Baseline chưa đạt budget cho hầu hết case — đây là lý do migration. P14 là gate nghiệm thu: case 1 phải route được chỉ từ `core/agent/README.md` + `completion/` + `termination/` + `tests/`, không cần đọc model adapter, SQLite implementation hay runtime composition.

## 5. Enforcement

Hợp đồng này được giữ bởi:

```text
tests/architecture/dependency_direction.rs   (apps -> runtime -> core -> kernel)
tests/architecture/forbidden_imports.rs      (không SQLite/HTTP/Win32 trong kernel/core)
tests/architecture/cyclic_dependencies.rs    (không vòng lặp)
tests/architecture/file_size.rs              (không god-file mới)
tests/architecture/module_boundaries.rs      (không service.rs/types.rs; layer direction)
tests/architecture/public_surface.rs         (surface tường minh, không rò infra)
```

Nợ cũ được freeze trong `architecture-debt.toml` (mỗi entry có `remove_by_phase`); vi phạm mới fail ngay. P13 yêu cầu allowlist = 0.
