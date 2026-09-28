Từ tree hiện tại, tôi đề xuất **không rewrite toàn bộ cấu trúc**. Phần `capabilities/`, `integrations/`, `platform/`, `runtime/`, `kernel/`, `protocol/` hiện tại đã có nền tảng tốt; vấn đề chủ yếu là ownership chưa đủ rõ, Desktop bị tách đôi, security/execution/platform chồng trách nhiệm, và một số feature như recording/computer-use chưa có domain layer riêng. :chatgpt-content-reference{index="0"} :chatgpt-content-reference{index="1"}

## Kiến trúc thư mục đích tôi đề xuất

```text
WindAgent/
│
├── apps/                              # Product entrypoints ONLY
│   ├── desktop/
│   │   ├── Cargo.toml
│   │   ├── src/
│   │   │   ├── main.rs
│   │   │   ├── commands/
│   │   │   ├── bootstrap/
│   │   │   └── presentation/
│   │   ├── ui/
│   │   │   ├── src/
│   │   │   ├── public/
│   │   │   └── package.json
│   │   ├── capabilities/
│   │   └── tauri.conf.json
│   │
│   ├── cli/
│   │   ├── Cargo.toml
│   │   ├── src/
│   │   └── tests/
│   │
│   ├── host/
│   │   ├── Cargo.toml
│   │   ├── src/
│   │   └── tests/
│   │
│   └── supervisor/
│       ├── Cargo.toml
│       └── src/
│
├── capabilities/                      # Business/domain capabilities
│   │
│   ├── agent/
│   │   ├── README.md
│   │   ├── CAPABILITY.toml
│   │   │
│   │   ├── session/
│   │   │   └── wind-session/
│   │   │       ├── src/
│   │   │       │   ├── domain/
│   │   │       │   ├── lifecycle/
│   │   │       │   ├── history/
│   │   │       │   ├── recovery/
│   │   │       │   └── ports/
│   │   │       └── tests/
│   │   │
│   │   └── runtime/
│   │       └── wind-agent/
│   │           ├── src/
│   │           │   ├── domain/
│   │           │   ├── execution/
│   │           │   ├── scheduler/
│   │           │   ├── tasks/
│   │           │   ├── workers/
│   │           │   ├── verification/
│   │           │   ├── recovery/
│   │           │   ├── termination/
│   │           │   ├── budget/
│   │           │   └── ports/
│   │           └── tests/
│   │
│   ├── intelligence/
│   │   ├── README.md
│   │   ├── CAPABILITY.toml
│   │   │
│   │   ├── context/
│   │   │   └── wind-context/
│   │   │       └── src/
│   │   │           ├── context/
│   │   │           ├── planning/
│   │   │           ├── evidence/
│   │   │           ├── history/
│   │   │           ├── working_set/
│   │   │           └── budget/
│   │   │
│   │   ├── code/
│   │   │   └── wind-code-intelligence/
│   │   │       └── src/
│   │   │           ├── graph/
│   │   │           ├── language/
│   │   │           ├── ranking/
│   │   │           ├── retrieval/
│   │   │           └── snapshot/
│   │   │
│   │   └── decision/
│   │       └── wind-decision/
│   │           └── src/
│   │               ├── effort/
│   │               ├── model/
│   │               ├── tool/
│   │               ├── routing/
│   │               └── ports/
│   │
│   ├── execution/
│   │   ├── README.md
│   │   ├── CAPABILITY.toml
│   │   │
│   │   ├── tooling/
│   │   │   └── wind-tooling/
│   │   │       └── src/
│   │   │           ├── domain/
│   │   │           ├── registry/
│   │   │           ├── lifecycle/
│   │   │           └── execution/
│   │   │
│   │   └── broker/
│   │       └── wind-execution-broker/
│   │           └── src/
│   │               ├── file/
│   │               ├── process/
│   │               ├── network/
│   │               ├── browser/
│   │               ├── desktop/
│   │               ├── audit/
│   │               └── ports/
│   │
│   ├── computer-use/
│   │   ├── README.md
│   │   ├── CAPABILITY.toml
│   │   └── wind-computer-use/
│   │       └── src/
│   │           ├── observation/
│   │           ├── action/
│   │           ├── target/
│   │           ├── session/
│   │           ├── lease/
│   │           ├── planning/
│   │           ├── recovery/
│   │           └── ports/
│   │
│   ├── recording/
│   │   ├── README.md
│   │   ├── CAPABILITY.toml
│   │   └── wind-recording/
│   │       └── src/
│   │           ├── domain/
│   │           ├── session/
│   │           ├── profile/
│   │           ├── lifecycle/
│   │           ├── recovery/
│   │           ├── export/
│   │           └── ports/
│   │
│   ├── workspace/
│   │   └── wind-workspace/
│   │
│   ├── security/
│   │   └── wind-security/
│   │       └── src/
│   │           ├── policy/
│   │           ├── approval/
│   │           ├── grants/
│   │           ├── authority/
│   │           └── ports/
│   │
│   ├── memory/
│   │   └── wind-memory/
│   │
│   ├── skills/
│   │   └── wind-skills/
│   │
│   └── evolution/
│       └── wind-evolution/
│
├── integrations/                      # Implement capability ports
│   │
│   ├── computer-use/
│   │   ├── browser/
│   │   │   └── wind-browser/
│   │   │       └── src/
│   │   │           ├── adapter.rs
│   │   │           ├── observation.rs
│   │   │           ├── actions.rs
│   │   │           ├── download.rs
│   │   │           ├── profile.rs
│   │   │           └── backend/
│   │   │
│   │   ├── desktop/
│   │   │   └── wind-desktop-control/
│   │   │       └── src/
│   │   │           ├── adapter.rs
│   │   │           ├── observation.rs
│   │   │           ├── input.rs
│   │   │           ├── accessibility.rs
│   │   │           └── backend/
│   │   │
│   │   └── vscode/
│   │       └── wind-vscode/
│   │
│   ├── recording/
│   │   └── wind-capture/
│   │       └── src/
│   │           ├── wgc/
│   │           ├── wasapi/
│   │           ├── encoder/
│   │           ├── muxer/
│   │           ├── segments/
│   │           └── adapter.rs
│   │
│   ├── creative/
│   │   ├── blender/
│   │   ├── unreal/
│   │   └── unity/
│   │
│   ├── external/
│   │   ├── meshy/
│   │   └── mcp/
│   │
│   └── plugin-host/
│       └── wind-plugin-host/
│
├── services/                          # Standalone long-running services
│   └── model-router/
│       ├── wind-model/
│       │   └── src/
│       │       ├── domain/
│       │       ├── catalog/
│       │       ├── routing/
│       │       ├── streaming/
│       │       └── ports/
│       │
│       └── wind-router/
│           └── src/
│               ├── api/
│               ├── dispatch/
│               ├── pool/
│               ├── quota/
│               ├── persistence/
│               ├── health/
│               └── metrics/
│
├── runtime/                           # Composition root
│   └── wind-runtime/
│       └── src/
│           ├── bootstrap/
│           ├── composition/
│           ├── control/
│           ├── facade/
│           ├── recovery/
│           ├── scheduling/
│           └── diagnostics/
│
├── platform/                          # Low-level technical primitives
│   └── wind-platform/
│       └── src/
│           ├── os/
│           │   └── windows/
│           │       ├── process.rs
│           │       ├── job.rs
│           │       ├── token.rs
│           │       ├── sandbox.rs
│           │       └── credentials.rs
│           │
│           ├── process/
│           ├── filesystem/
│           ├── ipc/
│           ├── database/
│           ├── configuration/
│           ├── observability/
│           ├── messaging/
│           └── secrets/
│
├── kernel/                            # Tiny dependency-free primitives
│   └── wind-kernel/
│       └── src/
│           ├── identity.rs
│           ├── event.rs
│           ├── error.rs
│           ├── time.rs
│           └── cancellation.rs
│
├── protocol/                          # Cross-process wire contracts
│   └── wind-protocol/
│       └── src/
│           ├── command.rs
│           ├── control.rs
│           ├── event.rs
│           ├── receipt.rs
│           ├── schema.rs
│           └── version.rs
│
├── evaluation/
│   ├── wind-evaluation/
│   ├── tasks/
│   └── release/
│
├── testing/
│   └── wind-fixtures/
│
├── tests/
│   ├── architecture/
│   ├── contracts/
│   ├── system/
│   │   ├── agent/
│   │   ├── execution/
│   │   ├── computer-use/
│   │   ├── recording/
│   │   ├── integrations/
│   │   ├── recovery/
│   │   └── release/
│   └── acceptance/
│
├── fixtures/
│   ├── provider/
│   ├── workspace/
│   ├── protocol/
│   ├── browser/
│   ├── desktop/
│   └── recording/
│
├── schemas/
├── migrations/
├── config/
├── scripts/
├── skills/
├── python/
│
├── docs/
│   ├── README.md
│   │
│   ├── architecture/
│   │   ├── README.md
│   │   ├── system-map.md
│   │   ├── dependency-rules.md
│   │   ├── capability-map.md
│   │   ├── execution-boundary.md
│   │   ├── computer-use.md
│   │   ├── recording.md
│   │   ├── model-routing.md
│   │   └── adr/
│   │
│   ├── development/
│   │   ├── current/
│   │   └── archive/
│   │
│   ├── operations/
│   └── reports/
│
├── Cargo.toml
├── Cargo.lock
├── ARCHITECTURE.md
├── README.md
├── SUPPORT_MATRIX.md
├── pyproject.toml
├── uv.lock
└── rust-toolchain.toml
```

## 1. Điểm thay đổi quan trọng nhất: `apps/` chỉ là shell

Hiện tại `apps/desktop` chứa khá nhiều application logic như `mission.rs`, `delegation.rs`, `runs.rs`, `features/recording`, `features/memory`, `features/skills`; trong khi `apps/desktop-app` lại là Tauri shell. :chatgpt-content-reference{index="2"}

Tôi sẽ gom:

```text
apps/desktop
```

thành **một Desktop app duy nhất**.

Nhưng không chuyển toàn bộ code từ `apps/desktop` sang đó.

Ví dụ:

```text
mission.rs
delegation.rs
recording/mod.rs
skills/mod.rs
memory/mod.rs
```

nếu chứa domain/application logic thì phải chuyển xuống:

```text
capabilities/
```

Desktop chỉ còn:

```text
UI
Tauri commands
presentation
bootstrap
IPC/control client
```

Nguyên tắc:

```text
Desktop chết
≠
Agent chết
```

Agent vẫn phải chạy qua Host/Runtime mà không phụ thuộc Tauri.

---

# 2. Thêm `computer-use/` làm capability chính thức

Đây là thay đổi tôi cho là rất cần.

Hiện Browser và Desktop nằm trong `integrations/`, có adapter/backend/observation/fixture nhưng chưa thể hiện rõ một domain chung cho Computer Use. :chatgpt-content-reference{index="3"}

Tôi sẽ tạo:

```text
capabilities/computer-use/
```

nó định nghĩa:

```text
Observation
Action
Target
ActionResult
ComputerSession
Lease
Coordinate
Element
Screenshot
Recovery
ComputerUsePort
```

Ví dụ:

```rust
trait ComputerUsePort {
    async fn observe(...) -> Observation;
    async fn execute(Action) -> ActionResult;
}
```

Sau đó:

```text
wind-browser
wind-desktop-control
wind-vscode
```

chỉ implement port.

Như vậy Main Agent không biết:

```text
Playwright
CDP
Windows UI Automation
CUA
VS Code API
```

Nó chỉ biết:

```text
ComputerUsePort
```

Đây là điều rất quan trọng nếu sau này bạn muốn:

```text
Decider-2B
OpenJev
Gemini Live
GPT
DeepSeek
```

đều có thể điều khiển cùng một execution layer.

---

# 3. Decider-2B không nằm trong Desktop integration

Tôi sẽ tạo:

```text
capabilities/intelligence/decision/
```

và đặt abstraction kiểu:

```text
DecisionRequest
DecisionContext
DecisionPolicy
DecisionResult

EffortDecision
ModelDecision
ToolDecision
ComputerActionDecision
```

Nhưng model cụ thể:

```text
decider-2b-v10
```

không được làm cả architecture phụ thuộc vào nó.

Nó chỉ là implementation:

```text
DecisionPort
      ▲
      │
Decider2BAdapter
```

Sau này thay bằng model khác không ảnh hưởng Computer Use.

---

# 4. Tách Security và Execution Broker

Hiện `wind-security` chứa cả:

```text
policy
approval
grants
broker
sandbox
```

:chatgpt-content-reference{index="4"}

Tôi cho rằng đây là ownership chưa đúng.

Kiến trúc đích:

```text
security
   │
   │ Decision
   ▼
execution broker
   │
   │ authorized execution
   ▼
platform
```

Cụ thể:

```text
capabilities/security/
    Policy Engine
    Approval
    Grant
    Authority

capabilities/execution/broker/
    File Broker
    Process Broker
    Network Broker
    Browser Broker
    Desktop Broker

platform/
    CreateProcess
    Windows Token
    Job Object
    Filesystem
    IPC
    Sandbox primitive
```

Security trả:

```text
ALLOW
DENY
REQUIRE_APPROVAL
```

Broker thực hiện.

Platform không được tự quyết định:

```text
"agent có được phép chạy PowerShell không?"
```

Platform chỉ biết:

```text
"hãy chạy process này với constraint X"
```

---

# 5. Sandbox thuộc `platform`, policy sandbox thuộc `security`

Đây là điểm cần phân biệt.

Ví dụ:

```text
security/
    SandboxRequirement {
        network: Deny,
        workspace_write: Scoped,
        child_process: Restricted
    }
```

nhưng:

```text
platform/os/windows/sandbox.rs
```

thực hiện bằng:

```text
AppContainer
Restricted Token
Job Object
ACL
Process mitigation
...
```

Vì vậy nếu AppContainer lỗi:

```text
Policy
    ↓
SandboxRequirement
    ↓
Platform backend
       ├ AppContainer
       ├ Restricted Token
       └ another supported backend
```

Agent không cần biết sandbox backend nào đang được dùng.

---

# 6. Recording cũng phải là capability, Capture chỉ là adapter

Hiện toàn bộ capture khá lớn và đã có audio, encoding, segments, export, native backend... :chatgpt-content-reference{index="5"}

Nhưng nó đang đứng ở:

```text
integrations/capture
```

Tôi sẽ tách:

```text
capabilities/recording
```

chứa:

```text
RecordingSession
RecordingProfile
RecordingState
RecordingPolicy
SegmentPolicy
Recovery
Export request
```

và:

```text
integrations/recording/wind-capture
```

chứa:

```text
WGC
WASAPI
NVENC
FFmpeg
MKV
Windows native APIs
```

Do đó domain nói:

```text
1080p
60 fps
system audio
microphone
segment duration
```

Adapter quyết định cách thực hiện bằng Windows.

---

# 7. `platform` phải cực kỳ "ngu"

Platform hiện đã chứa database, filesystem, IPC, OS Windows, process và isolation. :chatgpt-content-reference{index="6"}

Phần này tôi giữ.

Nhưng đặt invariant:

```text
platform MUST NOT depend on:

agent
intelligence
computer-use
recording
skills
memory
evolution
desktop
```

Ví dụ đúng:

```rust
platform::process::spawn(spec)
platform::filesystem::atomic_write(...)
platform::ipc::pipe(...)
```

Ví dụ sai:

```rust
platform::execute_agent_tool(...)
platform::approve_command(...)
platform::run_desktop_action(...)
```

---

# 8. Runtime chỉ là Composition Root

Hiện `wind-runtime` đang làm khá nhiều thứ từ bootstrap, composition, control, facade tới course/evolution/schedule. :chatgpt-content-reference{index="7"}

Tôi muốn giảm nó thành nơi **lắp ráp hệ thống**:

```text
Runtime
 ├ Agent
 ├ Session
 ├ Intelligence
 ├ Tooling
 ├ Security
 ├ Broker
 ├ Computer Use
 ├ Recording
 ├ Integrations
 ├ Router client
 └ Persistence
```

Không nên xuất hiện business rule kiểu:

```rust
if browser_action { ... }
if recording { ... }
if blender { ... }
```

trong composition root.

---

# 9. Integrations được chia theo domain thay vì một danh sách phẳng

Hiện tại:

```text
integrations/
    capture
    blender
    browser
    desktop
    host
    mcp
    meshy
    research
    sdk
    unity
    unreal
    vscode
```

:chatgpt-content-reference{index="8"}

Khi số lượng integration tăng lên 30–50 cái, tree này sẽ xuống cấp nhanh.

Tôi nhóm:

```text
integrations/

computer-use/
    browser/
    desktop/
    vscode/

recording/
    capture/

creative/
    blender/
    unreal/
    unity/

external/
    meshy/
    mcp/

plugin-host/
```

Nhưng lưu ý: **group directory không chứa business logic**. Nó chỉ giúp navigation.

---

# 10. Dependency direction cuối cùng

Tôi muốn architecture tests enforce chính xác graph này:

```text
                       ┌─────────────┐
                       │    apps     │
                       └──────┬──────┘
                              │
                              ▼
                       ┌─────────────┐
                       │   runtime   │
                       └──────┬──────┘
                              │
              ┌───────────────┼──────────────┐
              ▼               ▼              ▼
       capabilities      integrations      services
              │               │
              │               ▼
              │           platform
              │               │
              └───────┬───────┘
                      ▼
                 kernel/protocol
```

Chi tiết hơn:

```text
Agent
 │
 ├──── Intelligence
 │
 ├──── Tooling
 │
 ├──── Computer Use
 │
 ├──── Recording
 │
 ├──── Workspace
 │
 └──── Security contracts

Execution Broker
 │
 ├──── Security
 └──── Platform

Browser Adapter
 │
 ├──── Computer Use contracts
 └──── Platform

Desktop Adapter
 │
 ├──── Computer Use contracts
 └──── Platform
```

Và cấm:

```text
platform → capabilities            X
kernel → anything                  X
security → desktop                 X
agent → Windows API                X
agent → Playwright                 X
agent → WGC                        X
computer-use → Playwright          X
recording → WGC                    X
integration → runtime              X
```

---

# 11. Mapping từ tree hiện tại sang tree mới

| Hiện tại | Đích |
|---|---|
| `apps/desktop` | Logic chuyển vào capabilities; shell merge vào `apps/desktop` |
| `apps/desktop-app` | `apps/desktop` |
| `capabilities/agent/wind-agent` | `capabilities/agent/runtime/wind-agent` |
| `capabilities/agent/session` | Giữ |
| `capabilities/intelligence/context` | Giữ |
| `wind-code-intelligence` | `intelligence/code/` |
| mới | `intelligence/decision/` |
| `capabilities/execution/wind-tooling` | `execution/tooling/` |
| `security/broker` | `execution/broker/` |
| `security/sandbox` | policy → security; implementation → platform |
| mới | `capabilities/computer-use/` |
| `integration-browser` | `integrations/computer-use/browser` |
| `integration-desktop` | `integrations/computer-use/desktop` |
| `integration-vscode` | `integrations/computer-use/vscode` |
| `integrations/capture` | `integrations/recording/capture` |
| mới | `capabilities/recording/` |
| Blender/Unreal/Unity | `integrations/creative/` |
| Meshy/MCP | `integrations/external/` |
| `integration-host` | `integrations/plugin-host` |
| `services/router` | `services/model-router` |
| `crates/wind-fixtures` | `testing/wind-fixtures` |
| `crates/wind-architecture-tests` | bỏ hoặc nhập vào `tests/architecture` |
| root reports/plans | `docs/development/archive` / `docs/reports` |

---

# 12. Mỗi capability nên dùng cùng một template

Điều này đặc biệt hữu ích cho AI.

Ví dụ:

```text
capabilities/<name>/
├── README.md
├── ARCHITECTURE.md
├── CAPABILITY.toml
└── wind-<name>/
    ├── Cargo.toml
    ├── src/
    │   ├── domain/
    │   ├── application/
    │   ├── ports/
    │   ├── error.rs
    │   └── lib.rs
    └── tests/
```

Và `README.md` của mỗi capability chỉ cần trả lời:

```text
WHAT
WHY
OWNS
DOES NOT OWN
PUBLIC API
DEPENDENCIES
INVARIANTS
PRODUCTION PATH
TEST ENTRYPOINTS
```

Tôi đánh giá đây là cải tiến có tác động rất lớn tới việc agent đọc repo.

---

# 13. Tree mà AI nhìn vào đầu tiên chỉ cần thế này

Thay vì bắt model đọc hàng trăm file:

```text
WindAgent
│
├── apps             Product entrypoints
├── capabilities     What WindAgent can do
├── integrations     How it talks to external systems
├── services         Independent services
├── runtime          How everything is assembled
├── platform         OS / DB / IPC primitives
├── kernel           Shared primitives
├── protocol         Wire contracts
├── evaluation       Product evaluation
├── tests            Cross-module tests
└── docs             Authoritative documentation
```

Đây mới là triết lý **"gom để AI đọc tốt"** mà tôi nghĩ phù hợp với WindAgent.

Tôi sẽ **không gom Agent + Intelligence + Memory + Skills vào một crate duy nhất**. Điều đó có vẻ giúp AI vì ít folder hơn, nhưng thực tế context của model sẽ bị nhiễu: sửa scheduler lại đọc cả memory, sửa context lại thấy evolution. Cấu trúc hiện tại đã phân capability khá tốt; nên **gom theo domain, không gom theo số lượng file**. :chatgpt-content-reference{index="9"}

Nếu chọn kiến trúc này, tôi sẽ coi nó là **WindAgent Architecture VNext**, và migration nên ưu tiên theo thứ tự `Desktop merge → Security/Broker boundary → Computer Use → Recording → Integration grouping`, thay vì di chuyển toàn bộ repo trong một commit.