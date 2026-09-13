# WIND AGENT CORE V2

## Feature-Oriented Clean Modular Architecture

---

# 1. Mục tiêu kiến trúc

Wind Agent Core V2 tối ưu cho ba đối tượng cùng lúc:

```text
Human developer
      +
Coding Agent
      +
Runtime correctness
```

Thứ tự ưu tiên:

```text
1. Code locality
2. Explicit ownership
3. Simple dependency direction
4. Runtime invariants
5. Testability
6. Extensibility
7. Theoretical purity
```

Kiến trúc không cố gắng tạo thật nhiều layer hoặc abstraction.

Mục tiêu là khi AI được giao:

```text
"Sửa termination logic của agent"
```

nó gần như chỉ cần đọc:

```text
core/agent/termination/
core/agent/execution/
core/agent/tests/
```

thay vì phải dò:

```text
wind-domain
wind-contracts
wind-agent-runtime
wind-event-runtime
wind-storage
wind-context-core
wind-model-gateway
wind-app
```

Kiến trúc hiện tại đang chia chính các concern đó thành nhiều crate độc lập.

---

# 2. Kiểu kiến trúc

Kiến trúc đích:

```text
Feature-Oriented Modular Monolith
           +
Clean Dependency Direction
           +
Ports & Adapters
           +
Explicit Composition Root
```

Không phải:

```text
Layer-first architecture
```

Không phải:

```text
microservices
```

Không phải:

```text
micro-crate architecture
```

Và cũng không phải:

```text
một wind-core khổng lồ
```

Đơn vị tổ chức chính là:

```text
CAPABILITY
```

Ví dụ:

```text
agent
session
model
context
tooling
workspace
security
memory
```

---

# 3. Kiến trúc tổng thể

```text
┌──────────────────────────────────────────────────────────────┐
│                         APPLICATIONS                         │
│                                                              │
│ CLI          Desktop          Web/API          Daemon        │
└────────────────────────────┬─────────────────────────────────┘
                             │
                             ▼
┌──────────────────────────────────────────────────────────────┐
│                     COMPOSITION RUNTIME                      │
│                                                              │
│ Bootstrap                                                    │
│ Dependency wiring                                            │
│ Config loading                                               │
│ Process lifecycle                                            │
│ Runtime startup / shutdown                                   │
└────────────────────────────┬─────────────────────────────────┘
                             │
                             ▼
┌──────────────────────────────────────────────────────────────┐
│                           CORE                               │
│                                                              │
│  Agent      Session      Model       Context                 │
│                                                              │
│  Tooling    Workspace    Security    Memory                  │
│                                                              │
│                    Shared Kernel                             │
└───────┬───────────────────────┬──────────────────────────────┘
        │                       │
        │ ports                 │ ports
        ▼                       ▼
┌───────────────────┐   ┌─────────────────────────────────────┐
│     ADAPTERS      │   │              PLATFORM               │
│                   │   │                                     │
│ Providers         │   │ SQLite                              │
│ Repositories      │   │ Filesystem                          │
│ Tool executors    │   │ Process                             │
│ Browser           │   │ IPC                                 │
│ Desktop           │   │ Event transport                     │
│ Secrets           │   │ Logging / metrics                   │
└───────────────────┘   └─────────────────────────────────────┘
```

Dependency direction bắt buộc:

```text
apps
 ↓
runtime/composition
 ↓
core application
 ↓
core domain
 ↓
kernel
```

Adapters:

```text
adapter
   │
   ▼
 core port
```

Core **không import adapter**.

---

# 4. Cấu trúc repository đích

```text
wind-agent/
│
├── Cargo.toml
├── Cargo.lock
├── pyproject.toml
├── README.md
├── WIND.md
│
├── config/
│   ├── wind.toml
│   ├── agents.toml
│   ├── models.toml
│   ├── providers.toml
│   ├── tools.toml
│   ├── policy.toml
│   ├── sandbox.toml
│   ├── recording.toml
│   └── logging.toml
│
├── core/
│   │
│   ├── kernel/
│   │
│   ├── agent/
│   │
│   ├── session/
│   │
│   ├── model/
│   │
│   ├── context/
│   │
│   ├── tooling/
│   │
│   ├── workspace/
│   │
│   ├── security/
│   │
│   └── memory/
│
├── adapters/
│   ├── persistence/
│   ├── providers/
│   ├── tools/
│   ├── filesystem/
│   ├── browser/
│   ├── desktop/
│   ├── secrets/
│   └── messaging/
│
├── platform/
│   ├── database/
│   ├── filesystem/
│   ├── process/
│   ├── network/
│   ├── ipc/
│   ├── os/
│   ├── observability/
│   └── configuration/
│
├── runtime/
│   ├── composition/
│   ├── bootstrap/
│   ├── lifecycle/
│   └── diagnostics/
│
├── intelligence/
│   ├── planning/
│   ├── retrieval/
│   ├── review/
│   ├── summarization/
│   ├── research/
│   └── evaluation/
│
├── apps/
│   ├── cli/
│   ├── daemon/
│   ├── desktop/
│   └── web/
│
├── tests/
│   ├── architecture/
│   ├── e2e/
│   ├── acceptance/
│   ├── chaos/
│   ├── performance/
│   └── benchmark/
│
├── migrations/
├── scripts/
├── artifacts/
└── docs/
```

---

# 5. Shared Kernel

`kernel` phải cực nhỏ.

```text
core/kernel/
├── Cargo.toml
└── src/
    ├── lib.rs
    │
    ├── identity/
    │   ├── session_id.rs
    │   ├── turn_id.rs
    │   ├── task_id.rs
    │   ├── agent_id.rs
    │   ├── event_id.rs
    │   └── correlation_id.rs
    │
    ├── error/
    │   ├── error_code.rs
    │   ├── runtime_error.rs
    │   └── result.rs
    │
    ├── time/
    │   ├── clock.rs
    │   └── timestamp.rs
    │
    ├── cancellation/
    │   ├── token.rs
    │   └── reason.rs
    │
    └── event/
        ├── event_id.rs
        └── event_metadata.rs
```

Không được đưa vào kernel:

```text
Agent
Session
Model
Provider
TaskQueue
Workspace
Approval
Tool
```

Nếu kernel bắt đầu chứa business concept thì nó sẽ trở thành `wind-domain` phiên bản mới.

---

# 6. Agent Core

Đây là module quan trọng nhất.

```text
core/agent/
├── Cargo.toml
├── README.md
├── ARCHITECTURE.md
│
└── src/
    ├── lib.rs
    ├── facade.rs
    │
    ├── domain/
    │   ├── agent.rs
    │   ├── turn.rs
    │   ├── turn_state.rs
    │   ├── turn_phase.rs
    │   ├── strategy.rs
    │   ├── budget.rs
    │   └── error.rs
    │
    ├── execution/
    │   ├── execute_turn.rs
    │   ├── execution_loop.rs
    │   ├── model_step.rs
    │   ├── tool_step.rs
    │   ├── transition.rs
    │   └── execution_context.rs
    │
    ├── completion/
    │   ├── completion_output.rs
    │   ├── classifier.rs
    │   ├── truncated.rs
    │   ├── reasoning_only.rs
    │   └── recovery_nudge.rs
    │
    ├── termination/
    │   ├── termination_policy.rs
    │   ├── stop_condition.rs
    │   ├── goal_completed.rs
    │   ├── loop_detector.rs
    │   └── timeout.rs
    │
    ├── verification/
    │   ├── verifier.rs
    │   ├── verification_result.rs
    │   ├── feedback.rs
    │   └── evidence.rs
    │
    ├── recovery/
    │   ├── retry.rs
    │   ├── repair.rs
    │   ├── replan.rs
    │   ├── rollback.rs
    │   └── escalation.rs
    │
    ├── cancellation/
    │   ├── cancel_turn.rs
    │   └── cancellation_registry.rs
    │
    ├── ports/
    │   ├── model_port.rs
    │   ├── context_port.rs
    │   ├── tool_port.rs
    │   ├── turn_repository.rs
    │   ├── session_reader.rs
    │   ├── event_publisher.rs
    │   └── verifier_port.rs
    │
    └── tests/
        ├── state_machine.rs
        ├── completion.rs
        ├── termination.rs
        ├── cancellation.rs
        ├── recovery.rs
        └── execution.rs
```

Không còn:

```text
agent/service.rs
```

kiểu 57 KB như hiện tại. Snapshot hiện tại đã có `service.rs` khoảng 57 KB và đồng thời nắm storage, events, gateway, catalog, config và cancellation state, tức responsibility đã quá rộng.

---

# 7. Agent execution pipeline

Luồng chuẩn:

```text
TurnRequested
     │
     ▼
LoadTurn
     │
     ▼
ValidateRunnable
     │
     ▼
BuildContext
     │
     ▼
ModelStep
     │
     ├───────────────┐
     │               │
     ▼               ▼
ToolCalls         Completion
     │               │
     ▼               ▼
ToolStep        ClassifyOutput
     │               │
     └───────┐       │
             ▼       ▼
          VerifyResult
               │
       ┌───────┴────────┐
       │                │
       ▼                ▼
    Continue         Terminate
       │                │
       └──── loop ──────┘
```

`ExecutionLoop` chỉ orchestration.

Nó không:

```text
parse provider-specific fields
run SQLite SQL
execute shell directly
build UI events
load TOML directly
```

---

# 8. Completion là first-class concept

B02 từ G04 chứng minh completion không thể chỉ là `String`.

Runtime hiện tại phải phân biệt empty completion, reasoning-only và truncated output.

Model:

```rust
pub enum CompletionOutput {
    Complete(CompletedResponse),
    ToolRequest(Vec<ToolCall>),
    Empty,
    ReasoningOnly,
    Truncated(TruncatedResponse),
}
```

Sau đó:

```text
CompletionClassifier
        │
        ▼
TerminationPolicy
```

Không cho `finish_reason` từ provider tự quyết định trực tiếp turn state.

---

# 9. Turn state machine

Authority duy nhất:

```text
core/agent/domain/turn_state.rs
```

Ví dụ:

```text
CREATED
   │
   ▼
RUNNING
   │
   ├──► WAITING_MODEL
   │
   ├──► WAITING_TOOL
   │
   ├──► VERIFYING
   │
   ├──► RECOVERING
   │
   ├──► COMPLETED
   ├──► FAILED
   └──► CANCELLED
```

Terminal:

```text
COMPLETED
FAILED
CANCELLED
```

Invariant:

```text
terminal -> non-terminal = impossible
```

B03 đã chứng minh đây là correctness invariant thực tế, không phải chi tiết implementation.

Transition chỉ đi qua:

```rust
TurnStateMachine::transition()
```

Không cho repository hoặc handler tự gán:

```rust
turn.state = ...
```

---

# 10. Session Core

```text
core/session/
├── Cargo.toml
├── README.md
│
└── src/
    ├── lib.rs
    ├── facade.rs
    │
    ├── domain/
    │   ├── session.rs
    │   ├── session_state.rs
    │   ├── snapshot.rs
    │   └── history.rs
    │
    ├── lifecycle/
    │   ├── create_session.rs
    │   ├── resume_session.rs
    │   ├── pause_session.rs
    │   ├── fork_session.rs
    │   ├── archive_session.rs
    │   └── delete_session.rs
    │
    ├── recovery/
    │   ├── recover_session.rs
    │   ├── restore_snapshot.rs
    │   └── reconcile_turns.rs
    │
    ├── history/
    │   ├── conversation.rs
    │   └── compaction.rs
    │
    ├── ports/
    │   ├── session_repository.rs
    │   ├── snapshot_repository.rs
    │   └── event_publisher.rs
    │
    └── tests/
```

Session sở hữu:

```text
session lifecycle
session state
session history
resume/fork/archive
snapshot semantics
```

Agent sở hữu:

```text
turn execution
agent loop
verification
completion
termination
```

Không trộn hai responsibility.

---

# 11. Model Core

Model Gateway hiện tại không nên tồn tại như một “siêu subsystem” độc lập.

Nó trở thành capability `model`.

```text
core/model/
├── Cargo.toml
├── README.md
│
└── src/
    ├── lib.rs
    ├── facade.rs
    │
    ├── domain/
    │   ├── model.rs
    │   ├── provider.rs
    │   ├── capability.rs
    │   ├── request.rs
    │   ├── response.rs
    │   ├── usage.rs
    │   ├── pricing.rs
    │   └── error.rs
    │
    ├── routing/
    │   ├── router.rs
    │   ├── candidate.rs
    │   ├── capability_matcher.rs
    │   ├── health_score.rs
    │   ├── cost_score.rs
    │   └── fallback.rs
    │
    ├── streaming/
    │   ├── stream_event.rs
    │   ├── assembler.rs
    │   ├── activity.rs
    │   ├── commitment.rs
    │   └── terminal_guard.rs
    │
    ├── catalog/
    │   ├── catalog.rs
    │   ├── alias.rs
    │   └── metadata.rs
    │
    ├── application/
    │   ├── complete.rs
    │   ├── stream.rs
    │   ├── discover_models.rs
    │   └── test_connection.rs
    │
    ├── ports/
    │   ├── provider_port.rs
    │   ├── credential_port.rs
    │   ├── catalog_port.rs
    │   └── usage_repository.rs
    │
    └── tests/
```

B01/B05 được biến thành architecture-level invariant:

```text
reasoning activity counts as stream activity

exactly one terminal stream outcome
```

G04 đã phát hiện và sửa cả hai loại lỗi này.

---

# 12. Provider adapters

Provider-specific implementation nằm ngoài core.

```text
adapters/providers/
├── Cargo.toml
└── src/
    ├── openai/
    │   ├── adapter.rs
    │   ├── request.rs
    │   ├── response.rs
    │   ├── stream.rs
    │   └── error.rs
    │
    ├── google/
    ├── groq/
    ├── mistral/
    ├── openrouter/
    ├── opencode/
    ├── zen/
    ├── kiraai/
    ├── nvidia/
    ├── ollama/
    └── openai_compatible/
```

Các adapter implement:

```rust
impl ProviderPort for GoogleProvider
impl ProviderPort for GroqProvider
impl ProviderPort for KiraProvider
```

Agent không biết:

```text
Google
Groq
OpenAI
KiraAI
```

Agent chỉ biết:

```text
ModelPort
```

---

# 13. Context Core

```text
core/context/
├── Cargo.toml
├── README.md
└── src/
    ├── lib.rs
    │
    ├── context_builder.rs
    │
    ├── context_request.rs
    │
    ├── context_result.rs
    │
    ├── instruction/
    │   ├── instruction.rs
    │   ├── scope.rs
    │   ├── hierarchy.rs
    │   └── compiler.rs
    │
    ├── history/
    │   ├── message.rs
    │   ├── selection.rs
    │   └── compaction.rs
    │
    ├── budget/
    │   ├── token_budget.rs
    │   └── allocation.rs
    │
    ├── provenance/
    │   ├── source.rs
    │   └── provenance.rs
    │
    ├── ports/
    │   ├── memory_reader.rs
    │   └── instruction_source.rs
    │
    └── tests/
```

`wind-context-core` và `wind-instruction-runtime` hiện tại được gom thành một capability vì AI thường cần đọc chúng cùng nhau.

---

# 14. Tooling Core

```text
core/tooling/
├── Cargo.toml
├── README.md
└── src/
    ├── lib.rs
    │
    ├── domain/
    │   ├── tool.rs
    │   ├── tool_call.rs
    │   ├── tool_result.rs
    │   └── tool_error.rs
    │
    ├── registry/
    │   ├── registry.rs
    │   └── descriptor.rs
    │
    ├── execution/
    │   ├── execute_tool.rs
    │   ├── validate_call.rs
    │   ├── normalize_result.rs
    │   └── timeout.rs
    │
    ├── lifecycle/
    │   ├── tool_state.rs
    │   └── transition.rs
    │
    ├── ports/
    │   ├── tool_executor.rs
    │   ├── policy_port.rs
    │   └── audit_port.rs
    │
    └── tests/
```

Actual tools:

```text
adapters/tools/
├── filesystem/
├── shell/
├── git/
├── code/
├── browser/
├── desktop/
└── user_input/
```

---

# 15. Tool transition semantics

B04 phải được giữ nguyên ở cấp kiến trúc.

Transition API:

```rust
pub struct TransitionResult<S> {
    pub previous: S,
    pub current: S,
    pub changed: bool,
}
```

Luồng:

```text
attempt transition
       │
       ▼
TransitionResult
       │
       ├── changed = false
       │       └── no terminal event
       │
       └── changed = true
               └── publish event
```

Không được:

```text
update row
publish event regardless
```

G04 đã chứng minh stale/duplicate operation có thể làm phát terminal event sai.

---

# 16. Security Core

Thay:

```text
wind-policy
wind-approval
wind-sandbox
```

bằng một capability:

```text
core/security/
├── Cargo.toml
└── src/
    ├── policy/
    │   ├── evaluator.rs
    │   ├── rule.rs
    │   ├── matcher.rs
    │   └── precedence.rs
    │
    ├── risk/
    │   ├── classifier.rs
    │   ├── filesystem.rs
    │   ├── shell.rs
    │   ├── network.rs
    │   └── credential.rs
    │
    ├── approval/
    │   ├── request.rs
    │   ├── decision.rs
    │   └── service.rs
    │
    ├── sandbox/
    │   ├── profile.rs
    │   └── capability.rs
    │
    ├── ports/
    │   ├── approval_repository.rs
    │   └── sandbox_executor.rs
    │
    └── tests/
```

Protected-file compliance của Wind đang là một điểm mạnh: fair benchmark có `0` violation trong khi OpenCode có `3`.

Do đó security boundary phải được giữ rõ và không để tool adapter bypass.

---

# 17. Workspace Core

```text
core/workspace/
├── Cargo.toml
└── src/
    ├── workspace.rs
    ├── authority.rs
    │
    ├── git/
    │   ├── repository.rs
    │   ├── branch.rs
    │   ├── diff.rs
    │   ├── checkpoint.rs
    │   └── rollback.rs
    │
    ├── worktree/
    │   ├── create.rs
    │   ├── assign.rs
    │   ├── merge.rs
    │   └── cleanup.rs
    │
    ├── lock/
    ├── snapshot/
    ├── ports/
    └── tests/
```

Filesystem implementation nằm ở adapter/platform.

Workspace Core chỉ quản lý semantics.

---

# 18. Memory Core

```text
core/memory/
├── Cargo.toml
└── src/
    ├── memory.rs
    ├── working.rs
    ├── episodic.rs
    ├── semantic.rs
    ├── project.rs
    ├── retention.rs
    ├── authority.rs
    ├── ports/
    └── tests/
```

Embedding, vector DB hoặc retrieval engine cụ thể là adapter/intelligence.

---

# 19. Persistence architecture

Giai đoạn đầu vẫn giữ database infrastructure tập trung.

```text
platform/database/
├── Cargo.toml
└── src/
    ├── sqlite/
    │   ├── database.rs
    │   ├── connection.rs
    │   ├── transaction.rs
    │   ├── wal.rs
    │   └── pragma.rs
    │
    ├── migration.rs
    ├── backup.rs
    ├── restore.rs
    └── integrity.rs
```

Repository adapters:

```text
adapters/persistence/
├── session/
├── agent/
├── model/
├── tooling/
├── security/
├── memory/
└── events/
```

Như vậy:

```text
database mechanics
```

và:

```text
domain persistence mapping
```

không bị trộn.

---

# 20. Transaction boundary

Transaction semantics là một phần cần bảo vệ.

Không để:

```text
Agent
 ↓
SQLite details
```

Nhưng cũng không abstract transaction đến mức mất atomicity.

Adapter có thể expose một operation giàu semantics:

```rust
trait TurnRepository {
    fn start_if_nonterminal(
        &self,
        turn: TurnId,
    ) -> Result<TransitionResult<TurnState>>;

    fn finish_if_running(
        &self,
        turn: TurnId,
        state: TerminalState,
    ) -> Result<TransitionResult<TurnState>>;
}
```

Thay vì:

```rust
fn update_state(id, state)
```

API giàu semantics giúp AI khó phá invariant hơn.

---

# 21. Messaging / Event infrastructure

```text
platform/messaging/
├── Cargo.toml
└── src/
    ├── bus.rs
    ├── envelope.rs
    ├── sequence.rs
    ├── publisher.rs
    ├── subscriber.rs
    └── replay.rs
```

Event definitions thuộc module owner:

```text
core/agent/events.rs
core/session/events.rs
core/model/events.rs
core/tooling/events.rs
```

Không tạo một folder global chứa hàng trăm event schema.

---

# 22. Composition Root

```text
runtime/composition/
├── Cargo.toml
└── src/
    ├── lib.rs
    ├── runtime_builder.rs
    ├── core_modules.rs
    ├── adapters.rs
    ├── providers.rs
    ├── repositories.rs
    └── services.rs
```

Ví dụ:

```text
RuntimeBuilder
   │
   ├── create SQLite
   ├── create EventBus
   ├── create ProviderRegistry
   ├── create repositories
   ├── wire ModelFacade
   ├── wire ContextFacade
   ├── wire ToolFacade
   ├── wire AgentFacade
   └── return WindRuntime
```

Composition Root là nơi duy nhất được biết gần như toàn bộ implementation.

---

# 23. WindRuntime

```text
runtime/bootstrap/
└── src/
    ├── wind_runtime.rs
    ├── bootstrap.rs
    ├── recovery.rs
    └── shutdown.rs
```

Public API có thể đơn giản:

```rust
pub struct WindRuntime {
    pub sessions: SessionFacade,
    pub agents: AgentFacade,
    pub models: ModelFacade,
    pub tools: ToolFacade,
}
```

Apps không truy cập repository trực tiếp.

---

# 24. CLI

```text
apps/cli/
├── Cargo.toml
└── src/
    ├── main.rs
    ├── app.rs
    │
    ├── commands/
    │   ├── chat.rs
    │   ├── run.rs
    │   ├── resume.rs
    │   ├── session.rs
    │   ├── model.rs
    │   ├── provider.rs
    │   ├── tool.rs
    │   └── doctor.rs
    │
    ├── presentation/
    │   ├── output.rs
    │   ├── stream.rs
    │   └── diff.rs
    │
    └── client/
        └── runtime_client.rs
```

CLI chỉ làm:

```text
parse input
invoke facade
render result
```

Không chứa business logic.

---

# 25. Desktop / UI

UI cũng feature-first.

```text
apps/desktop/
├── src-tauri/
│
└── ui/
    └── src/
        ├── app/
        │   ├── router/
        │   ├── layout/
        │   └── bootstrap/
        │
        ├── features/
        │   ├── chat/
        │   ├── sessions/
        │   ├── agents/
        │   ├── models/
        │   ├── providers/
        │   ├── tools/
        │   ├── workspace/
        │   ├── recording/
        │   └── settings/
        │
        └── shared/
            ├── ui/
            ├── api/
            ├── hooks/
            ├── types/
            └── utils/
```

Một feature:

```text
features/chat/
├── domain/
├── application/
├── infrastructure/
└── presentation/
```

Nhưng không bắt buộc tạo đủ bốn folder nếu feature nhỏ.

---

# 26. Intelligence Layer

Python không có execution authority.

```text
intelligence/
├── planning/
├── reasoning/
├── retrieval/
├── ranking/
├── summarization/
├── review/
├── verification/
├── research/
└── evaluation/
```

Core Rust gọi Python qua port:

```rust
trait PlanningPort
trait SemanticReviewPort
trait RetrievalPort
```

Python không:

```text
mutate workspace
run tools
change turn state
commit transactions
own API keys
```

---

# 27. File naming rules

Tên file phải mô tả hành vi.

Ưu tiên:

```text
execute_turn.rs
cancel_turn.rs
route_model.rs
verify_result.rs
recover_session.rs
resolve_tool.rs
build_context.rs
```

Tránh:

```text
service.rs
manager.rs
helper.rs
utils.rs
common.rs
misc.rs
types.rs
```

`types.rs` chỉ được dùng nếu chứa một nhóm type thực sự nhỏ và có cohesion rõ ràng.

---

# 28. File-size policy

Architecture CI:

|        LOC | Policy                        |
| ---------: | ----------------------------- |
|    `< 400` | bình thường                   |
|  `400–700` | review                        |
| `700–1000` | warning                       |
|    `>1000` | architecture failure mặc định |

Có whitelist cho:

```text
generated code
migration
static schema
test fixture
```

Mục đích không phải ép code nhỏ bằng mọi giá.

Mục đích là ngăn `service.rs` trở thành một subsystem 50 KB.

---

# 29. Module README cho AI

Mỗi core module bắt buộc có:

```text
README.md
ARCHITECTURE.md
```

`README.md` tối đa khoảng 100–150 dòng.

Template:

```text
Purpose

Public API

Owned concepts

Dependencies

Runtime flow

Critical invariants

Common modification paths

Tests
```

Ví dụ `core/agent/README.md` phải trả lời ngay:

```text
Muốn sửa loop ở đâu?
Muốn sửa termination ở đâu?
Muốn sửa completion ở đâu?
Muốn sửa recovery ở đâu?
Agent được gọi Model bằng cách nào?
Agent được gọi Tool bằng cách nào?
State authority nằm ở đâu?
```

Đây là phần cực kỳ quan trọng đối với AI coding.

---

# 30. Public surface rule

Mỗi module expose rất ít.

Ví dụ:

```rust
pub use facade::AgentFacade;
pub use domain::{TurnId, TurnState};
pub use ports::{ModelPort, ToolPort};
```

Internal:

```rust
pub(crate)
```

Không cho module khác truy cập:

```text
agent::execution::internal::...
```

---

# 31. Cross-module communication

Ưu tiên:

```text
Facade
Port
Domain event
```

Không:

```text
module A
   ↓
module B internal repository
```

Ví dụ Agent cần Session:

```rust
trait SessionReader {
    fn get_session(&self, id: &SessionId)
        -> Result<SessionView>;
}
```

Agent không import:

```text
session/sqlite/session_repository.rs
```

---

# 32. Test architecture

Local test:

```text
core/agent/src/tests/
core/model/src/tests/
core/session/src/tests/
```

Cross-module:

```text
tests/integration/
```

Full-system:

```text
tests/e2e/
```

Architecture:

```text
tests/architecture/
├── dependency_direction.rs
├── forbidden_imports.rs
├── module_boundaries.rs
├── file_size.rs
├── public_surface.rs
└── cyclic_dependencies.rs
```

---

# 33. G04 compatibility suite

Trước khi refactor phải freeze các invariant sau thành characterization tests:

```text
terminal state cannot resurrect
reasoning stream counts as activity
reasoning-only is not completion
truncated output is not completion
single terminal gateway event
stale tool transition emits no terminal event
cancelled request cannot complete
protected path cannot mutate
verification feedback contains actionable evidence
valid completion terminates execution
```

Các bug B01–B07 trong stabilization report chính là bằng chứng tại sao những invariant này phải được biến thành architecture gates.

---

# 34. Benchmark gate

Sau mỗi migration lớn:

```text
cargo fmt
        ↓
cargo clippy -D warnings
        ↓
cargo test --workspace
        ↓
architecture tests
        ↓
G04 coding benchmark
```

Baseline compatibility:

```text
390 passed
0 failed
1 ignored
```

Benchmark không nhất thiết phải nhanh hơn ngay.

Nhưng không được regression:

```text
correctness
protected-file safety
terminal semantics
```

---

# 35. Runtime optimization boundary

Một lợi ích lớn của kiến trúc mới là latency có khu vực sở hữu rõ ràng.

Benchmark hiện cho thấy Wind median `192.9s`, OpenCode `97.8s`; Wind có nhiều tool-call và duplicate hơn.

Sau refactor:

```text
core/agent/execution/
core/agent/termination/
core/agent/completion/
```

trở thành ba vùng chính để tối ưu:

```text
tool economy
duplicate-call avoidance
early completion
termination
```

Không phải đọc toàn hệ thống.

---

# 36. Mapping kiến trúc hiện tại → Core V2

| Hiện tại                   | Core V2                                    |
| -------------------------- | ------------------------------------------ |
| `wind-domain`              | phân về từng `core/<module>/domain`        |
| `wind-contracts`           | phân về module owner                       |
| `wind-session-runtime`     | `core/session`                             |
| `wind-agent-runtime`       | `core/agent`                               |
| `wind-model-gateway`       | `core/model`                               |
| `wind-model-catalog`       | `core/model/catalog`                       |
| `wind-providers`           | `adapters/providers`                       |
| `wind-context-core`        | `core/context`                             |
| `wind-instruction-runtime` | `core/context/instruction`                 |
| `wind-tool-runtime`        | `core/tooling` + `adapters/tools`          |
| `wind-policy`              | `core/security/policy`                     |
| `wind-approval`            | `core/security/approval`                   |
| `wind-sandbox`             | `core/security/sandbox` + platform         |
| `wind-workspace`           | `core/workspace`                           |
| `wind-memory-core`         | `core/memory`                              |
| `wind-storage`             | `platform/database` + persistence adapters |
| `wind-event-runtime`       | `platform/messaging`                       |
| `wind-command-runtime`     | module application/facade                  |
| `wind-secrets`             | `adapters/secrets`                         |
| `wind-observability`       | `platform/observability`                   |
| `wind-config`              | `platform/configuration`                   |
| `wind-app`                 | `runtime/composition`                      |
| `apps/cli`                 | giữ delivery layer                         |

---

# 37. Migration strategy

Không big-bang.

| Wave | Nội dung                             | Behavior change |
| ---- | ------------------------------------ | --------------- |
| M0   | Freeze tests + invariants            | Không           |
| M1   | Tạo `core/kernel`                    | Không           |
| M2   | Refactor `agent-runtime` nội bộ      | Không           |
| M3   | Tạo `core/agent`                     | Không           |
| M4   | Tạo `core/model`                     | Không           |
| M5   | Tạo `core/context`                   | Không           |
| M6   | Tạo `core/session`                   | Không           |
| M7   | Tạo `core/tooling`                   | Không           |
| M8   | Tạo `core/security`                  | Không           |
| M9   | Di chuyển adapters/platform          | Không           |
| M10  | Thu nhỏ `wind-app` thành composition | Không           |
| M11  | Xóa compatibility crates             | Không           |
| M12  | Bắt đầu optimize loop/latency        | Có kiểm soát    |

Sau M11 mới bắt đầu thay đổi behavior.

---

# 38. Compatibility bridge

Trong thời gian migration:

```text
old crate API
     │
     ▼
compat facade
     │
     ▼
new module
```

Ví dụ:

```rust
// wind-agent-runtime compatibility crate

pub use wind_core_agent::{
    AgentFacade,
    TurnState,
    ExecuteTurnRequest,
};
```

Nhờ đó các app cũ vẫn compile.

Không cần sửa toàn repository trong một commit.

---

# 39. Kiến trúc crate cuối cùng

Không cần hơn 20 Rust crates cho core.

Đích hợp lý:

```text
core/
    wind-kernel
    wind-agent
    wind-session
    wind-model
    wind-context
    wind-tooling
    wind-workspace
    wind-security
    wind-memory

platform/
    wind-platform

adapters/
    wind-adapters

runtime/
    wind-runtime

apps/
    wind-cli
    wind-desktop
    wind-daemon
```

Khoảng:

```text
12–15 workspace crates
```

thay vì để mỗi subsystem nhỏ thành một crate riêng.

Các module nội bộ chịu trách nhiệm chia nhỏ code.

---

# 40. Dependency graph cuối cùng

```text
                    apps
                     │
                     ▼
                 wind-runtime
                     │
           ┌─────────┼─────────┐
           ▼         ▼         ▼
       wind-agent wind-session wind-model
           │         │         │
           ├─────────┼─────────┤
           ▼         ▼         ▼
      wind-context wind-tooling wind-security
           │         │         │
           └─────────┼─────────┘
                     ▼
                 wind-kernel


wind-adapters
     │
     ├──── implements model ports
     ├──── implements tool ports
     ├──── implements persistence ports
     └──── implements security ports

wind-platform
     │
     ├──── SQLite
     ├──── filesystem
     ├──── IPC
     ├──── process
     └──── observability
```

Không circular dependencies.

---

# 41. AI navigation model

Một coding agent nên suy luận được:

```text
"Agent timeout?"
→ core/agent/termination

"Agent keeps calling same tool?"
→ core/agent/execution
→ core/agent/termination

"Reasoning stream timeout?"
→ core/model/streaming

"Google response parsing bug?"
→ adapters/providers/google

"Session resume bug?"
→ core/session/recovery

"SQLite corruption?"
→ platform/database

"Protected file violation?"
→ core/security
→ adapters/tools/filesystem

"Wrong history/context?"
→ core/context
```

Nếu AI vẫn cần grep 15 crate để trả lời những câu này thì kiến trúc refactor chưa đạt mục tiêu.

---

# 42. Definition of Done cho Core V2

Core V2 chỉ được coi là hoàn thành khi:

```text
AI có thể định vị capability từ tên folder.

Một feature core không bị chia qua >3 top-level areas.

Không còn god-service >1000 LOC.

Core không import SQLite/Reqwest/Tauri/Clap.

Provider implementation không lọt vào Agent.

Repository không sở hữu business transition rules.

Turn state có single authority.

Stream terminal event có single authority.

Tool transition có idempotent semantics.

G04 invariant suite PASS.

390 regression tests không giảm.

Benchmark safety không regression.

Architecture dependency tests PASS.

Compatibility crates được xóa.

README/ARCHITECTURE của từng module đầy đủ.
```

---

# 43. Architecture principle cuối cùng

Kiến trúc Wind Agent Core V2 nên tuân theo:

```text
COLOCATE WHAT CHANGES TOGETHER

HIDE WHAT DOES NOT MATTER TO THE CALLER

MAKE INVALID STATE TRANSITIONS HARD TO EXPRESS

MAKE OWNERSHIP OBVIOUS FROM THE FILE TREE

MAKE THE FIRST FILE AN AI OPENS THE RIGHT FILE
```

Mục tiêu cuối cùng không phải:

```text
"Clean Architecture hoàn hảo"
```

mà là:

```text
AI đọc nhanh
     ↓
AI hiểu đúng
     ↓
AI sửa đúng khu vực
     ↓
AI chạy test đúng phạm vi
     ↓
AI tiếp tục hoàn thiện Core
     ↓
ít regression hơn
```

Đó là kiến trúc phù hợp nhất với hướng phát triển Wind Agent hiện tại.
