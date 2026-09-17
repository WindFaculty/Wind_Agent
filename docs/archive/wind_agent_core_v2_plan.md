# WIND AGENT CORE V2 — KẾ HOẠCH REFACTOR AI-FIRST

## 1. Mục tiêu của đợt refactor

Đợt refactor này không nhằm viết lại Wind Agent.

Mục tiêu chính:

```text
AI nhận một vấn đề
        ↓
xác định được capability
        ↓
đọc README của capability
        ↓
mở 3–6 file liên quan
        ↓
hiểu authority + invariant
        ↓
sửa đúng khu vực
        ↓
chạy test đúng phạm vi
```

Thứ tự ưu tiên kiến trúc:

```text
1. AI code locality
2. Explicit ownership
3. Low cognitive load
4. Runtime invariant safety
5. Simple dependency direction
6. Testability
7. Extensibility
8. Theoretical architectural purity
```

Điều này phù hợp với nguyên tắc của kiến trúc đích: code locality, ownership và dependency đơn giản được ưu tiên trước theoretical purity.

---

# 2. Nguyên tắc migration bắt buộc

Trong toàn bộ P00 → P13 áp dụng:

```text
NO BIG-BANG

NO FEATURE EXPANSION

NO PERFORMANCE OPTIMIZATION

NO BEHAVIOR CHANGE

NO PROVIDER EXPANSION

NO MEMORY IMPLEMENTATION

NO DESKTOP/WEB/DAEMON IMPLEMENTATION
```

Chỉ P14 mới được phép thay đổi behavior để tối ưu.

Mọi commit phải:

```text
compile
+
test được
+
git bisect được
```

Không cho phép:

```text
commit A: move code, project broken
commit B: sửa compile
commit C: sửa test
```

Mỗi commit phải là một trạng thái hợp lệ.

Kiến trúc đích ban đầu cũng yêu cầu migration không big-bang và compatibility bridge trong quá trình chuyển đổi.

---

# 3. Target repository sau refactor

```text
wind-agent/
│
├── core/
│   │
│   ├── kernel/
│   │   └── wind-kernel
│   │
│   ├── agent/
│   │   └── wind-agent
│   │
│   ├── session/
│   │   └── wind-session
│   │
│   ├── model/
│   │   └── wind-model
│   │
│   ├── context/
│   │   └── wind-context
│   │
│   ├── tooling/
│   │   └── wind-tooling
│   │
│   ├── security/
│   │   └── wind-security
│   │
│   └── workspace/
│       └── wind-workspace
│
├── adapters/
│   └── wind-adapters/
│       └── src/
│           ├── providers/
│           ├── persistence/
│           ├── tools/
│           ├── filesystem/
│           ├── secrets/
│           └── protocol/
│
├── platform/
│   └── wind-platform/
│       └── src/
│           ├── database/
│           ├── filesystem/
│           ├── process/
│           ├── messaging/
│           ├── network/
│           ├── ipc/
│           ├── os/
│           ├── observability/
│           └── configuration/
│
├── runtime/
│   └── wind-runtime/
│       └── src/
│           ├── composition/
│           ├── bootstrap/
│           ├── lifecycle/
│           └── diagnostics/
│
├── protocol/
│   └── wind-protocol/        # chỉ nếu external wire API cần
│
├── intelligence/
│   └── ...                   # future
│
└── apps/
    ├── cli/
    ├── desktop/              # future
    ├── daemon/               # future
    └── web/                  # future
```

Mục tiêu:

```text
11–13 Rust crates
```

Không tạo crate chỉ để đạt con số kiến trúc.

---

# 4. Global Quality Gates

Các gate dùng xuyên suốt migration.

| Gate | Kiểm tra                                                |
| ---- | ------------------------------------------------------- |
| G0   | `cargo fmt --check`                                     |
| G1   | `cargo clippy --workspace --all-targets -- -D warnings` |
| G2   | `cargo test --workspace`                                |
| G3   | 10/10 G04 invariants                                    |
| G4   | Architecture dependency tests                           |
| G5   | File-size / forbidden dependency gate                   |
| G6   | Protected-file safety                                   |
| G7   | AI navigation acceptance                                |
| G8   | G04 coding benchmark                                    |

Baseline hiện tại phải được giữ ít nhất:

```text
390 passed
0 failed
1 ignored
```

và protected-file violation phải tiếp tục bằng 0.

---

# WAVE A — FREEZE VÀ BẢO VỆ BASELINE

# PHASE P00 — Freeze Runtime Behavior

## Mục tiêu

Không bắt đầu di chuyển architecture trước khi toàn bộ runtime invariant quan trọng có test bảo vệ.

Hiện báo cáo xác nhận chắc chắn 8/10 invariant; còn thiếu:

```text
stale tool transition emits no terminal event

cancelled request cannot complete
```

## Công việc

### P00.1 — Tạo refactor baseline manifest

Tạo:

```text
docs/refactor/
├── baseline.md
├── invariants.md
├── migration-ledger.md
└── architecture-debt.md
```

`baseline.md` ghi:

```text
baseline branch
baseline commit
workspace members
test count
benchmark result
protected-file result
god-file list
dependency violations
```

### P00.2 — Test stale tool transition race

Phải mô phỏng:

```text
Thread A
    transition RUNNING → COMPLETED

Thread B
    dùng stale state
    cố transition RUNNING → FAILED
```

Expected:

```text
Thread B:
changed = false

terminal event:
không publish lần hai
```

### P00.3 — Test cancel vs completion race

Mô phỏng:

```text
model request running

      ┌──── cancel
race ─┤
      └──── completion arrives
```

Invariant:

```text
CANCELLED
     ↓
COMPLETED

IMPOSSIBLE
```

### P00.4 — Freeze benchmark baseline

Lưu:

```text
success rate
median wall time
tool calls
duplicate calls
token use
protected violations
```

Current benchmark được dùng làm reference:

```text
Success     94.4%
Median      192.9 s
Tool calls  12 median
Protected   0
```

## Test

```text
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
G04 invariant suite
```

## Exit Gate

```text
10/10 invariants PASS
390+ tests PASS
0 regression
protected violation = 0
```

Nếu P00 không PASS:

```text
STOP MIGRATION
```

---

# PHASE P01 — Architecture Guardrails & AI Navigation Contract

## Mục tiêu

Xây hàng rào trước khi chuyển code.

Không dùng architecture test để bắt code cũ PASS ngay lập tức.

Dùng:

```text
DEBT ALLOWLIST
```

để:

```text
existing violation = allowed temporarily

new violation = forbidden
```

Hiện repository có 6 file >1000 LOC và 3 file trong vùng warning.

## Tạo

```text
tests/architecture/
├── dependency_direction.rs
├── forbidden_imports.rs
├── cyclic_dependencies.rs
├── file_size.rs
├── module_boundaries.rs
└── public_surface.rs
```

## File-size policy

```text
< 400       healthy

400–700     review

700–1000    warning

>1000       failure
```

Nhưng P01 sử dụng:

```text
architecture-debt.toml
```

Ví dụ:

```toml
[[file_size_debt]]
path = "crates/wind-storage/src/repository.rs"
reason = "legacy repository"
remove_by_phase = "P09"
```

Rule:

```text
existing debt → temporary PASS

new >1000 file → FAIL

file lớn hơn baseline → FAIL
```

## Dependency rules ban đầu

Tạo rule hướng tới:

```text
apps
 ↓
runtime
 ↓
core
 ↓
kernel

adapters ──implements──► core ports

platform → không import core business implementation
```

## AI Navigation Contract

Tạo:

```text
docs/architecture/ai-navigation.md
```

Định nghĩa budget:

```text
Typical bug/change:

Primary capability        <= 1
Supporting capability     <= 2
Top-level areas           <= 3
Primary files             <= 6
Context required          <= ~2000 LOC
```

## AI Navigation Cases

Tạo acceptance cases:

```text
Agent timeout
Duplicate tool calls
Reasoning stream timeout
Provider parser bug
Session recovery bug
Protected file violation
Wrong context/history
Cancel-vs-complete race
```

Mỗi case khai báo expected area.

Ví dụ:

```text
Agent timeout
→ core/agent/termination

Google stream parser
→ adapters/providers/google

Session recovery
→ core/session/recovery
```

Kiến trúc đích đã đưa ra mô hình navigation tương tự và coi việc phải grep nhiều crate là dấu hiệu refactor chưa đạt mục tiêu.

## Exit Gate

Architecture test infrastructure tồn tại nhưng không làm baseline fail vì debt cũ.

Không được xuất hiện architecture debt mới từ P01 trở đi.

---

# WAVE B — TẠO CORE THEO CAPABILITY

# PHASE P02 — Extract `wind-kernel`

## Mục tiêu

Tạo shared kernel cực nhỏ.

Không business concept.

## Di chuyển

Từ:

```text
wind-domain
wind-contracts
```

sang:

```text
core/kernel/
```

Các concept:

```text
identity/
    SessionId
    TurnId
    TaskId
    AgentId
    EventId
    CorrelationId

error/
    ErrorCode
    RuntimeError
    Result

time/
    Clock
    Timestamp

cancellation/
    CancellationToken
    CancellationReason

event/
    EventId
    EventMetadata
```

## Không được đưa vào kernel

```text
TurnState
SessionState
AgentStrategy
Model
Tool
Provider
Approval
Workspace
```

## Compatibility

Crate cũ:

```rust
pub use wind_kernel::SessionId;
pub use wind_kernel::TurnId;
```

Caller chưa cần sửa ngay.

## Architecture Gate

`wind-kernel` không được phụ thuộc:

```text
wind-agent
wind-model
wind-session
wind-storage
rusqlite
reqwest
windows-sys
clap
tauri
```

## AI Navigation Result

Trước:

```text
ID/error/time/cancel
→ wind-domain + wind-contracts
```

Sau:

```text
primitive runtime concept
→ core/kernel
```

## Exit Gate

```text
kernel compile independently

workspace tests PASS

kernel không chứa business concept

compatibility imports PASS
```

---

# PHASE P03 — Decompose Agent Runtime In-Place

Đây là phase có giá trị AI-locality lớn nhất.

Hiện `wind-agent-runtime/src/service.rs` khoảng 1.561 LOC và một `AgentRuntime` đang giữ storage, events, bus, gateway, catalog, config, cancellation...

## Mục tiêu

Chưa move crate.

Trước tiên:

```text
wind-agent-runtime
```

được tổ chức lại nội bộ thành capability layout.

Lý do:

```text
split responsibility first
move ownership second
```

giảm phạm vi lỗi.

## Target nội bộ

```text
wind-agent-runtime/src/
├── facade.rs
│
├── domain/
│   ├── agent.rs
│   ├── turn.rs
│   ├── turn_state.rs
│   ├── turn_phase.rs
│   ├── strategy.rs
│   └── budget.rs
│
├── execution/
│   ├── execute_turn.rs
│   ├── execution_loop.rs
│   ├── model_step.rs
│   ├── tool_step.rs
│   └── execution_context.rs
│
├── completion/
│   ├── completion_output.rs
│   ├── classifier.rs
│   ├── reasoning_only.rs
│   ├── truncated.rs
│   └── recovery_nudge.rs
│
├── termination/
│   ├── termination_policy.rs
│   ├── stop_condition.rs
│   ├── timeout.rs
│   └── loop_detector.rs
│
├── verification/
│
├── recovery/
│
├── cancellation/
│
├── ports/
│
└── tests/
```

## Thứ tự tách

```text
1. pure domain types

2. completion classification

3. cancellation registry

4. verification

5. termination

6. model step

7. tool step

8. execution loop

9. facade
```

Không bắt đầu bằng `execution_loop`, vì đó là điểm kết nối nhiều responsibility nhất.

## Important Rule

Chỉ:

```text
move
rename
extract
```

Không:

```text
rewrite algorithm
optimize loop
change timeout
change completion rule
```

## State machine preparation

Tạo:

```text
domain/turn_state.rs
execution/transition.rs
```

nhưng repository CAS hiện tại vẫn được sử dụng.

Authority bắt đầu dịch về Agent.

## File Size Exit

Sau P03:

```text
service.rs = deleted

coding.rs = split

all agent production files <700 LOC

prefer <400 where natural
```

Không ép chia file vô nghĩa chỉ để dưới 400.

## AI Navigation Result

Ví dụ:

```text
"reasoning-only bị complete"

BEFORE
service.rs
coding.rs
types.rs
contracts/model.rs

AFTER
completion/
termination/
tests/completion.rs
```

## Exit Gate

```text
Agent public behavior unchanged
390+ regression tests PASS
10/10 invariants PASS
no file >700 LOC in Agent
```

---

# PHASE P04 — Create `core/wind-agent`

## Mục tiêu

Chuyển Agent từ subsystem crate thành capability core thật sự.

## Di chuyển

```text
crates/wind-agent-runtime
        ↓
core/agent/wind-agent
```

## Tạo ports

```text
ports/
├── model_port.rs
├── context_port.rs
├── tool_port.rs
├── turn_repository.rs
├── session_reader.rs
├── event_publisher.rs
└── verifier_port.rs
```

Agent không được import trực tiếp:

```text
wind-storage
wind-model-gateway
wind-providers
wind-model-catalog
rusqlite
reqwest
```

## State Authority

Tạo:

```rust
TurnStateMachine::transition(...)
```

Domain quyết định:

```text
transition nào hợp lệ
```

Persistence chỉ đảm bảo:

```text
atomic compare-and-set
```

Mô hình:

```text
TurnStateMachine
      │
      │ validates
      ▼
TransitionIntent
      │
      ▼
TurnRepository Port
      │
      ▼
atomic persistence CAS
      │
      ▼
TransitionResult
```

Không cho:

```text
repository tự phát minh business transition
```

## Compatibility Bridge

Legacy:

```text
wind-agent-runtime
```

tạm thời trở thành:

```rust
pub use wind_agent::*;
```

hoặc wrapper ở API có signature cũ.

## Exit Gate

```text
wind-agent compile không cần storage/provider concrete

Agent tests PASS

compat crate PASS

dependency architecture PASS
```

---

# PHASE P05 — Build `core/wind-model`

## Mục tiêu

Gom:

```text
wind-model-gateway
wind-model-catalog
model domain trong wind-contracts
```

thành:

```text
core/model/wind-model
```

## Target

```text
core/model/src/
├── domain/
├── routing/
├── streaming/
├── catalog/
├── application/
├── ports/
└── tests/
```

## Streaming

Phải giữ nguyên hai invariant G04:

```text
reasoning counts as stream activity

exactly one terminal stream outcome
```

## Provider abstraction

Tạo:

```rust
trait ProviderPort
```

`wind-model` không được biết:

```text
OpenRouter
Google
Groq
Mistral
KiraAI
```

Core chỉ thấy:

```text
ProviderId
ModelId
Capability
ProviderPort
```

## Multi-instance-ready contract

Domain contract nên hỗ trợ ngay:

```text
ProviderInstanceId
CredentialReference
ModelCapability
ProviderHealth
ModelPricing
```

nhưng chưa implement provider mới.

## Existing Provider

Chỉ migrate:

```text
OpenRouter
ScriptedProvider
```

Không thêm Google/Groq/Mistral ở phase này.

## Compatibility

```text
wind-model-gateway
wind-model-catalog
```

trở thành re-export bridge.

## Exit Gate

```text
wind-model không import wind-providers

stream invariants PASS

existing OpenRouter behavior unchanged
```

---

# PHASE P06 — Refactor Tooling

Hiện `pipeline.rs` 1.247 LOC và `process.rs` 1.188 LOC đều vượt hard threshold.

## Mục tiêu

Tách:

```text
tool semantics
```

khỏi:

```text
actual tool execution
```

## Core

```text
core/tooling/
├── domain/
├── registry/
├── execution/
├── lifecycle/
├── ports/
└── tests/
```

Core sở hữu:

```text
Tool
ToolCall
ToolResult
validation
state transition
timeout semantics
registry semantics
```

## Adapter

Actual tools chuyển về:

```text
adapters/tools/
├── filesystem/
├── shell/
├── git/
├── process/
├── code/
├── browser/
├── desktop/
└── user_input/
```

Chỉ migrate những tool hiện có.

Không implement tool mới.

## Platform

Generic process primitives:

```text
platform/process
```

Windows-specific mechanics:

```text
platform/os/windows
```

## Transition Invariant

Tất cả terminal event phải dựa vào:

```rust
TransitionResult {
    previous,
    current,
    changed,
}
```

Chỉ:

```text
changed == true
```

mới publish state-change event.

## Exit Gate

```text
pipeline.rs deleted
process.rs split

tool core không phụ thuộc windows-sys

stale transition race PASS
```

---

# PHASE P07 — Session Core

## Mục tiêu

Gom toàn bộ session lifecycle và recovery về đúng owner.

## Di chuyển

```text
wind-session-runtime
        +
wind-app/recovery.rs session logic
        ↓
core/session
```

## Target

```text
core/session/src/
├── domain/
├── lifecycle/
├── recovery/
├── history/
├── ports/
└── tests/
```

## Session sở hữu

```text
create
resume
pause
fork
archive
delete
snapshot
recovery
history
```

Agent không sở hữu session lifecycle.

## Không implement

```text
semantic compaction
advanced memory
new snapshot design
```

Nếu compaction chưa tồn tại:

```text
không tạo dummy implementation
```

Có thể reserve interface khi thật sự cần dependency.

## Exit Gate

```text
session recovery không còn nằm wind-app

agent chỉ truy cập session qua SessionReader

all session tests PASS
```

---

# PHASE P08 — Context Core

## Mục tiêu

Gom:

```text
wind-context-core
+
wind-instruction-runtime
```

thành:

```text
core/context
```

Hai crate hiện rất nhỏ và chính báo cáo đánh giá nên được colocate.

## Target

```text
core/context/
├── context_builder.rs
├── instruction/
├── history/
├── budget/
├── provenance/
├── ports/
└── tests/
```

## Scope

Chỉ migrate behavior hiện tại.

Không implement:

```text
semantic retrieval
vector DB
memory consolidation
semantic compaction
```

## Context Port

Agent chỉ thấy:

```rust
ContextPort::build(...)
```

không biết instruction source/storage implementation.

## Exit Gate

```text
wind-context-core compatibility-only

wind-instruction-runtime compatibility-only

Agent no longer assembles context details
```

---

# PHASE P09 — Security + Workspace

Hai capability này xử lý authority nên ưu tiên locality hơn số lượng abstraction.

## P09-A Security

Gom:

```text
wind-policy
wind-approval
wind-sandbox semantics
```

vào:

```text
core/security
```

Target:

```text
security/
├── policy/
├── risk/
├── approval/
├── sandbox/
├── ports/
└── tests/
```

Core sở hữu:

```text
allow/deny semantics
risk classification
approval requirement
sandbox capability model
```

Core không sở hữu:

```text
Windows AppContainer implementation
process creation
filesystem implementation
```

## Security Adapter/Platform

```text
Windows sandbox execution
→ platform/os/windows

sandbox adapter
→ adapters/tools / adapters/security
```

Protected path authority tiếp tục là hard invariant.

## P09-B Workspace

Core sở hữu:

```text
Workspace
PathAuthority
WorkspaceContext
checkpoint semantics
```

Filesystem implementation ra ngoài.

Không implement mới:

```text
worktree orchestration
merge orchestration
advanced rollback
```

nếu code hiện chưa có.

## Exit Gate

```text
protected violation = 0

security core không windows-sys

workspace core không filesystem-specific implementation
```

---

# WAVE C — INFRASTRUCTURE & OWNERSHIP

# PHASE P10 — Split Persistence and Platform

Đây là phase rủi ro kỹ thuật cao nhất cùng với Agent.

Hiện:

```text
wind-storage/repository.rs       2345 LOC
wind-storage/tool_repository.rs  1329 LOC
```

và DB mechanics đang trộn domain persistence mapping.

## Nguyên tắc

Không rewrite SQL đồng loạt.

Thực hiện:

```text
classify
→ move
→ wrap
→ test
→ only then cleanup
```

## Platform Database

Di chuyển cơ học DB về:

```text
wind-platform/database/
├── sqlite/
├── connection.rs
├── transaction.rs
├── migration.rs
├── backup.rs
├── restore.rs
└── integrity.rs
```

Platform không biết:

```text
Turn
Agent
Session
ToolCall
```

## Persistence adapters

```text
wind-adapters/persistence/
├── agent/
├── session/
├── model/
├── tooling/
├── security/
└── events/
```

Mỗi repository implement port từ capability tương ứng.

## Transaction Semantics

Giữ atomicity.

Ví dụ:

```rust
complete_if_running(turn, result)
```

Adapter được phép dùng:

```sql
UPDATE ...
WHERE state = RUNNING
```

để bảo vệ race.

Nhưng business rule:

```text
RUNNING → COMPLETED hợp lệ hay không
```

phải thuộc Agent state machine.

Nói cách khác:

```text
Core decides validity

Adapter guarantees atomicity
```

## wind-artifacts

Phân loại:

```text
atomic filesystem primitive
→ platform/filesystem

artifact persistence implementation
→ adapters/filesystem/artifacts
```

Không tạo `core/artifacts` nếu artifact chưa có business lifecycle riêng.

## Event Infrastructure

```text
EventBus
sequence
replay
transport
→ platform/messaging
```

Event definition vẫn thuộc capability:

```text
core/agent/events.rs
core/session/events.rs
...
```

## Exit Gate

```text
wind-storage không còn god repository

atomicity tests PASS

crash recovery PASS

G04 state invariants PASS
```

---

# PHASE P11 — Dissolve `wind-contracts`

Không xóa `wind-contracts` quá sớm.

Chỉ làm sau khi tất cả capability owner đã tồn tại.

## Classification

Mỗi symbol trong `wind-contracts` được đưa vào một trong:

```text
kernel
agent
model
session
context
tooling
security
workspace
protocol
DELETE
```

Không có bucket:

```text
misc
common
shared
```

## Event ownership

Ví dụ:

```text
TurnCompleted
→ agent

SessionArchived
→ session

ModelRequestCompleted
→ model

ToolCompleted
→ tooling
```

## `wind-protocol`

Chỉ tạo nếu thực sự cần wire compatibility.

Nó chỉ được chứa:

```text
IPC DTO
wire message
schema version
serialization contract
external protocol envelope
```

Không chứa:

```text
business service
repository
state machine
routing policy
```

## Intermediate State

Cuối P11:

```text
wind-contracts
```

chỉ còn compatibility re-export.

Không còn owner logic.

## Exit Gate

AI sửa Agent không còn lý do phải mở `wind-contracts`.

Đây là gate rất quan trọng.

---

# PHASE P12 — Build `wind-runtime` Composition Root

## Mục tiêu

Thu nhỏ `wind-app`.

Hiện `wind-app` đang sở hữu wiring và expose nhiều internal handles. Báo cáo xác định app hiện có getter tới storage, bus, gateway, model catalog, tooling... trong khi target chỉ muốn app nhìn facade.

## Target

```text
runtime/wind-runtime/src/
├── composition/
│   ├── runtime_builder.rs
│   ├── core_modules.rs
│   ├── adapters.rs
│   ├── repositories.rs
│   └── providers.rs
│
├── bootstrap/
├── lifecycle/
└── diagnostics/
```

## Composition Root được phép biết

```text
AgentFacade
ModelFacade
SessionFacade
ToolFacade

SQLite adapters
OpenRouter adapter
filesystem adapter
EventBus
configuration
```

Đây là nơi duy nhất được biết gần như toàn hệ thống.

## Public Runtime

Hướng tới:

```rust
pub struct WindRuntime {
    pub agents: AgentFacade,
    pub sessions: SessionFacade,
    pub models: ModelFacade,
    pub tools: ToolFacade,
}
```

Không expose:

```text
storage()
repository()
sqlite()
gateway_internal()
provider_client()
```

## CLI

CLI:

```text
parse
invoke facade
render
```

Không có business logic.

## Exit Gate

```text
apps/cli → wind-runtime only

CLI không truy cập repository

wind-app compatibility-only
```

---

# WAVE D — CUTOVER & REMOVE LEGACY

# PHASE P13 — Remove Compatibility Crates

Chỉ P13 mới xóa legacy crates.

## Candidate removal

```text
wind-domain
wind-contracts
wind-agent-runtime
wind-model-gateway
wind-model-catalog
wind-providers
wind-context-core
wind-instruction-runtime
wind-tool-runtime
wind-policy
wind-approval
wind-sandbox
wind-storage
wind-event-runtime
wind-command-runtime
wind-secrets
wind-observability
wind-config
wind-app
wind-artifacts
```

Không nhất thiết tất cả biến mất nếu có lý do rõ ràng giữ lại.

Nhưng crate tồn tại chỉ để:

```rust
pub use ...
```

phải bị xóa.

## Crate Target

```text
wind-kernel
wind-agent
wind-session
wind-model
wind-context
wind-tooling
wind-security
wind-workspace
wind-platform
wind-adapters
wind-runtime
wind-cli
wind-protocol?   optional
```

Khoảng:

```text
12–13 crates
```

## Architecture Debt

Xóa:

```text
file-size allowlist
dependency allowlist
legacy import allowlist
```

P13 exit yêu cầu:

```text
architecture debt = 0
```

trừ exception chính thức:

```text
generated code
migration
fixture
static schema
```

## Full Gate

```text
fmt
clippy
workspace test
10/10 invariants
architecture tests
security tests
Windows tests
G04 benchmark
```

---

# PHASE P14 — AI Navigation Acceptance

Đây là phase nghiệm thu kiến trúc, không phải unit test thông thường.

## Test Case 1

Prompt:

```text
Agent không terminate sau khi đã có valid completion.
```

Expected route:

```text
core/agent/README.md
core/agent/completion/
core/agent/termination/
core/agent/tests/
```

Không cần:

```text
model adapter
SQLite implementation
runtime composition
```

## Test Case 2

```text
Reasoning stream vẫn hoạt động nhưng gateway timeout.
```

Expected:

```text
core/model/streaming/
```

Nếu provider parsing:

```text
adapters/providers/<provider>/
```

## Test Case 3

```text
Cancelled request lại chuyển COMPLETED.
```

Expected:

```text
core/agent/cancellation/
core/agent/domain/turn_state.rs
```

## Test Case 4

```text
Tool gọi đúng nhưng protected file bị sửa.
```

Expected:

```text
core/security/
core/workspace/
adapters/tools/filesystem/
```

## AI Locality Acceptance

Một normal change PASS nếu:

```text
primary capability <= 1
supporting capability <= 2
top-level areas <= 3
main files <= 6
```

Không đo cứng LOC cho mọi vấn đề, nhưng target khoảng:

```text
<= 2000 LOC context
```

Nếu một normal bug yêu cầu coding agent đọc:

```text
8 crates
15 files
6000 LOC
```

thì architectural migration chưa hoàn thành dù compile PASS.

---

# WAVE E — BEHAVIOR OPTIMIZATION

# PHASE P15 — Agent Loop & Latency Optimization

P15 là phase đầu tiên được phép thay đổi behavior.

Hiện benchmark cho thấy Wind tốt hơn về correctness nhưng còn yếu về latency và duplicate calls: Wind median 192,9 giây so với OpenCode 97,8 giây; duplicate calls cũng nhiều hơn.

Sau refactor, các vùng optimization đã có owner rõ:

```text
core/agent/execution
core/agent/completion
core/agent/termination
```

## P15.1 Duplicate-call detection

Xây:

```text
ToolCallFingerprint
RecentToolCallWindow
DuplicatePolicy
```

Phân biệt:

```text
same tool
+
same canonical args
+
same relevant context
```

Không chỉ compare raw JSON.

## P15.2 Loop detector

Detect:

```text
A → B → A → B

read same file repeatedly

run same failing command repeatedly

same model→tool→model cycle
```

## P15.3 Early completion

Nếu:

```text
completion usable
+
verification PASS
+
no pending required action
```

thì terminate sớm.

## P15.4 Tool economy

Model context có thể cung cấp:

```text
recent tool summary
known file state
last verification result
```

để tránh read lại.

## P15.5 Benchmark

Measure:

```text
success rate
wall time
tool calls
duplicate calls
input/output tokens
protected violations
```

Correctness không được đổi lấy tốc độ.

Priority:

```text
1. protected-file safety
2. correctness
3. completion correctness
4. fewer duplicate calls
5. lower latency
```

---

# 5. Phase Dependency Graph

```text
P00 Freeze
 │
 ▼
P01 Architecture Guards
 │
 ▼
P02 Kernel
 │
 ▼
P03 Agent Internal Split
 │
 ▼
P04 wind-agent
 │
 ├────────────► P05 wind-model
 │
 ├────────────► P06 tooling
 │
 ├────────────► P07 session
 │
 ├────────────► P08 context
 │
 └────────────► P09 security/workspace
                     │
                     ▼
                  P10 persistence/platform
                     │
                     ▼
                  P11 contracts dissolution
                     │
                     ▼
                  P12 runtime composition
                     │
                     ▼
                  P13 remove compatibility
                     │
                     ▼
                  P14 AI acceptance
                     │
                     ▼
                  P15 optimization
```

---

# 6. Recommended Commit Strategy

Không để một Phase thành một commit khổng lồ.

Ví dụ P03:

```text
P03.1 extract completion

P03.2 extract cancellation

P03.3 extract verification

P03.4 extract termination

P03.5 extract model step

P03.6 extract tool step

P03.7 extract execution loop

P03.8 delete service.rs
```

Sau mỗi commit:

```text
targeted test
+
workspace compile
```

Sau mỗi Phase:

```text
full workspace test
+
architecture tests
```

Sau major structural phases:

```text
P03
P04
P05
P06
P10
P12
P13
```

chạy G04 benchmark.

---

# 7. README / ARCHITECTURE requirement

Mỗi core capability bắt buộc có:

```text
README.md
ARCHITECTURE.md
```

README phải có phần đầu dạng routing table:

```text
IF YOU NEED TO CHANGE
```

Ví dụ Agent:

```text
Execution loop
→ src/execution/

Stops too early / too late
→ src/termination/

Empty / reasoning-only / truncated
→ src/completion/

Verification
→ src/verification/

Retry / repair
→ src/recovery/

Cancellation
→ src/cancellation/

Turn state
→ src/domain/turn_state.rs

Model interaction
→ src/ports/model_port.rs

Tool interaction
→ src/ports/tool_port.rs
```

Tài liệu đích cũng xác định README/ARCHITECTURE cấp module là thành phần quan trọng để AI tìm đúng khu vực code.

---

# 8. Definition of Done cuối cùng

Refactor chỉ hoàn thành khi đồng thời đạt:

```text
[ ] 10/10 G04 invariant PASS

[ ] >= baseline regression tests PASS

[ ] protected violation = 0

[ ] no production file >1000 LOC

[ ] no unexplained file >700 LOC

[ ] wind-contracts removed

[ ] compatibility crates removed

[ ] Agent does not depend on persistence implementation

[ ] Model does not depend on provider implementation

[ ] Tool core does not contain OS-specific executor

[ ] Security semantics isolated from Windows sandbox mechanics

[ ] database mechanics separated from repository mapping

[ ] state transition authority belongs to core/agent

[ ] event definitions belong to capability owners

[ ] runtime is the only composition root

[ ] apps cannot access repositories directly

[ ] architecture debt allowlist = 0

[ ] no circular dependency

[ ] README + ARCHITECTURE exists for every core capability

[ ] AI navigation acceptance PASS
```

Target architecture hiện cũng đặt single authority cho turn state, no god service, core không import SQLite/Reqwest/Tauri/Clap, compatibility crates phải được xóa và architecture tests phải PASS.

---

# 9. Thứ tự thực hiện thực tế tôi khuyến nghị

```text
P00
Freeze behavior

P01
Build architecture gates

P02
Kernel

P03
Split Agent god-service

P04
Create wind-agent

P05
Create wind-model

P06
Create wind-tooling

P07
Create wind-session

P08
Create wind-context

P09
Security + Workspace

P10
Persistence + Platform

P11
Kill ownership from wind-contracts

P12
Create wind-runtime

P13
Delete legacy compatibility crates

P14
AI navigation acceptance

P15
Optimize agent loop
```

Không nên bắt đầu bằng việc di chuyển toàn bộ folder thành:

```text
core/
adapters/
platform/
```

rồi mới sửa code.

Đó chỉ là **folder refactor**, không phải architectural refactor.

Thứ tự đúng là:

```text
Freeze behavior
        ↓
Establish authority
        ↓
Reduce god-files
        ↓
Create capability ownership
        ↓
Invert dependencies
        ↓
Move infrastructure
        ↓
Remove compatibility
        ↓
Optimize
```

---

# 10. Kết quả mong đợi

### Trước refactor

```text
"Agent completion bug"

AI phải suy đoán:

wind-agent-runtime?
wind-contracts?
wind-domain?
wind-model-gateway?
wind-storage?
wind-app?
```

### Sau refactor

```text
"Agent completion bug"

core/agent/README.md
      ↓
completion/
      ↓
termination/
      ↓
tests/
```

Đây là thước đo quan trọng nhất.

Nếu sau refactor repository đẹp hơn nhưng AI vẫn phải grep 10 crate để hiểu một lỗi, thì refactor thất bại.

Nếu AI có thể nhìn tên capability, mở đúng README, đọc vài file và sửa đúng invariant, thì Core V2 đã đạt mục tiêu.
