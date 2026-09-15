# KẾ HOẠCH HOÀN THIỆN WIND AGENT CLI

## 1. Mục tiêu cuối

Sau khi hoàn thành, người dùng Windows chỉ cần cài Wind Agent một lần.

Sau đó tại PowerShell hoặc CMD:

```powershell
cd D:\Projects\my-project

wind
```

sẽ mở interactive agent.

Ngoài ra:

```powershell
wind run "fix lỗi login và chạy test"
```

chạy một task coding trực tiếp.

```powershell
wind doctor
```

kiểm tra môi trường.

```powershell
wind models
wind providers
wind usage
```

quản lý model.

```powershell
wind chat
```

mở phiên chat.

```powershell
wind session ...
```

quản lý session.

Kiến trúc runtime hiện tại đã hỗ trợ phần lớn bề mặt này; cây lệnh hiện có gồm `doctor`, `config`, `schema`, `session`, `artifact`, `backup`, `chat`, `run`, `cancel`, `models`, `providers`, `usage`, `tools`, `approvals`, `approve`, `task`, `deps` và `debug`.

---

# PHASE 0 — FREEZE CLI PRODUCT CONTRACT

## Mục tiêu

Chốt rõ Wind CLI sẽ hoạt động thế nào trước khi tiếp tục mở rộng code.

Không thay Agent Core trong phase này.

## Contract đề xuất

### Interactive

```text
wind
```

→ mở agent interactive trong current working directory.

### One-shot

```text
wind run "task..."
```

→ chạy task rồi exit.

### Explicit chat

```text
wind chat
```

→ interactive chat/session mode.

### Kiểm tra

```text
wind doctor
```

### Thông tin

```text
wind --version
wind --help
```

### Machine mode

```text
wind --json ...
```

giữ nguyên để benchmark, CI và automation sử dụng.

## Quy tắc quan trọng

Không nên thêm ngay cú pháp:

```text
wind "fix bug"
```

vì positional argument ở root dễ xung đột với Clap subcommand.

MVP nên dùng:

```text
wind
wind run "..."
```

Sau khi CLI contract ổn định mới cân nhắc shorthand.

## Acceptance

```text
wind --help
wind --version
wind --json doctor
```

phải deterministic và có exit code ổn định.

---

# PHASE 1 — WINDOWS EXECUTABLE CONTRACT

## Mục tiêu

Bảo đảm build release tạo chính xác:

```text
wind.exe
```

chứ không bắt người dùng chạy:

```text
cargo run -p wind-cli
```

## Công việc

Kiểm tra `apps/cli/Cargo.toml`.

Chuẩn hóa:

```text
package: wind-cli
binary: wind
```

Binary production:

```text
target/release/wind.exe
```

Crash helper vẫn là binary test/phụ trợ:

```text
wind-crash-helper.exe
```

nhưng không đưa vào PATH người dùng bình thường.

## Build gate

```powershell
cargo build -p wind-cli --release --locked

.\target\release\wind.exe --version
.\target\release\wind.exe --help
.\target\release\wind.exe doctor
```

## Acceptance

Không cần Rust/Cargo sau khi `wind.exe` đã được build và phân phối.

---

# PHASE 2 — GLOBAL INSTALLATION VÀ PATH

## Mục tiêu

Cho phép gọi:

```powershell
wind
```

ở bất kỳ PowerShell/CMD nào.

## Runtime location đề xuất

```text
%LOCALAPPDATA%\WindAgent\
│
├── bin\
│   └── wind.exe
│
├── config\
├── logs\
├── cache\
└── versions\
```

Workspace data vẫn nằm trong project:

```text
project\
└── .wind\
```

Không trộn global runtime state với workspace state.

## Installer

Tạo:

```text
scripts/install.ps1
scripts/uninstall.ps1
```

`install.ps1` thực hiện:

```text
1. xác định Windows architecture
2. copy wind.exe
3. tạo %LOCALAPPDATA%\WindAgent\bin
4. thêm directory vào User PATH
5. tạo config mặc định nếu chưa có
6. chạy wind doctor
```

Không yêu cầu Administrator nếu không cần.

## Developer install

Hỗ trợ thêm:

```powershell
cargo install --path apps/cli --locked
```

nhưng đây chỉ là dev path.

## Acceptance

Mở terminal mới:

```powershell
where wind
wind --version
```

PowerShell:

```powershell
Get-Command wind
```

đều tìm thấy binary.

---

# PHASE 3 — BOOTSTRAP VÀ RUNTIME ROOT

## Mục tiêu

`wind` phải có thể khởi động trong một repo bất kỳ mà không yêu cầu người dùng hiểu cấu trúc nội bộ.

Runtime hiện tại đã có chuỗi bootstrap tương đối hoàn chỉnh: load config/logging, mở/migrate SQLite, tạo WorkspaceService, load provider, refresh intelligence, build model runtime, recovery, tooling và command dispatcher.

Việc cần làm chủ yếu là productize luồng đó.

## Workspace discovery

Khi chạy:

```powershell
cd D:\repo
wind
```

resolver:

```text
explicit --workspace
        ↓
current working directory
        ↓
git root nếu có
        ↓
current directory
```

Ví dụ:

```powershell
wind --workspace D:\repo
```

luôn override auto detection.

## Runtime directories

Trong project:

```text
.wind/
├── state/
├── intelligence/
├── artifacts/
├── snapshots/
├── backups/
├── quarantine/
├── runtime/
└── tmp/
```

## Không được

Không ghi:

```text
SQLite
logs
cache
temporary artifacts
```

lung tung vào source tree ngoài `.wind`.

---

# PHASE 4 — FIRST-RUN EXPERIENCE

Đây là một trong những phần hiện tại còn thiếu để biến architecture thành product.

## Mục tiêu

Lần đầu:

```powershell
wind
```

không được ném cho người dùng một stack trace kiểu:

```text
provider configuration missing
credential resolver failed
```

Mà phải có onboarding rõ ràng.

## Flow

```text
wind
 │
 ├─ config tồn tại?
 │
 ├─ provider tồn tại?
 │
 ├─ API credential tồn tại?
 │
 ├─ model mặc định tồn tại?
 │
 └─ workspace hợp lệ?
       ↓
     READY
```

Nếu thiếu:

```text
Wind Agent is not configured.

Run:
    wind setup
```

## Thêm command

```text
wind setup
```

Wizard cấu hình:

```text
Provider
Model
API credential
Default agent profile
Workspace policy
```

Không cần setup lại cho mỗi project.

---

# PHASE 5 — PROVIDER VÀ SECRET UX

Đây là P0 cho CLI thực tế.

Kiến trúc hiện tại đã hỗ trợ credential reference:

```text
secret://name
env://VAR
```

và Windows Credential Manager. Secret chỉ được resolve ở Model Gateway, không đi vào agent context/log.

## CLI đề xuất

```text
wind auth set openrouter
wind auth status
wind auth remove openrouter
```

Ví dụ:

```powershell
wind auth set openrouter
OpenRouter API key: ***************
Credential stored in Windows Credential Manager.
```

Không ghi key vào:

```text
providers.toml
wind.toml
logs
SQLite
history
```

## Provider commands

```text
wind providers
wind providers check
wind models
```

Ví dụ:

```text
Provider     Status
OpenRouter   READY
```

## Model config

```text
wind config set model openrouter/z-ai/glm-5.3-flash
```

hoặc equivalent config syntax hiện có.

## Acceptance

Sau setup:

```powershell
wind run "say hello"
```

phải thực hiện được một real model request.

---

# PHASE 6 — DEFAULT `wind` INTERACTIVE EXPERIENCE

## Mục tiêu

Biến:

```text
wind
```

thành entry point chính.

Hiện CLI đã có `chat` REPL và streaming support, vì vậy không nên tạo thêm execution engine khác.

Root command chỉ delegate:

```text
wind
 ↓
ChatCommand
 ↓
WindRuntime
 ↓
AgentFacade
```

## Startup UI

Ví dụ:

```text
Wind Agent 0.x

Workspace : D:\Projects\wind_agent
Model     : openrouter/glm-5.3-flash
Session   : new
Context   : indexed
Policy    : workspace-write

>
```

Không dump architecture/config dài.

## Commands trong REPL

Có thể hỗ trợ:

```text
/help
/status
/model
/session
/clear
/context
/tools
/usage
/cancel
/exit
```

Các slash command chỉ điều khiển client.

Không đưa business logic vào CLI.

---

# PHASE 7 — CODING TASK UX

Đây là phase biến Wind từ chatbot thành coding agent sử dụng được.

Execution engine hiện đã có loop model ↔ tool, duplicate-call detection, mutation gate, verification và completion semantics. Coding turn chỉ được COMPLETE sau verification PASS.

## Flow mong muốn

```text
User
 ↓
Task analysis
 ↓
Context planner
 ↓
Model
 ↓
Tool calls
 ↓
Read / search / symbols / process / mutate
 ↓
Verification
 ↓
Repair nếu cần
 ↓
Complete
```

## CLI rendering

Không dump toàn bộ internal event.

Thay vào đó:

```text
● Inspecting workspace
  read src/main.rs
  read Cargo.toml

● Planning
  identified 3 affected modules

● Editing
  modified src/runtime.rs

● Verifying
  cargo test -p wind-runtime
  PASS

✓ Completed
```

## JSON mode

Machine mode vẫn trả raw structured result:

```powershell
wind --json run "..."
```

---

# PHASE 8 — APPROVAL / SECURITY INTERACTION

Hiện policy mặc định là:

```text
read-only → ALLOW
mutation  → ASK
external  → DENY
```

Vì vậy nếu không làm phase này tốt thì CLI coding agent sẽ liên tục bị block dù backend đúng.

## Interactive approval

Ví dụ:

```text
Wind wants to modify:

src/runtime.rs
src/config.rs

Allow?

[Y] once
[A] allow similar changes this session
[N] deny
```

Nhưng approval vẫn phải bind vào operation/hash hiện tại.

Không được biến `A` thành bypass security global.

## Non-interactive

Nếu chạy:

```text
wind run ...
```

trong CI không có TTY và operation cần ASK:

```text
EXIT_APPROVAL_REQUIRED
```

không treo process chờ input.

## Full-access

Không biến:

```text
--yes
```

thành bypass sandbox.

Nếu sau này có:

```text
--dangerously-skip-approvals
```

thì phải là explicit development feature, không phải default.

---

# PHASE 9 — WORKSPACE INTELLIGENCE HARDENING

Đây là phần cần xử lý trước khi coi Wind là coding CLI hoàn chỉnh.

Hiện L1/L2/L3 intelligence đã tồn tại:

```text
L1 facts
 ↓
L2 relations
 ↓
L3 architecture
 ↓
Retrieval Planner
 ↓
Context Pack
```

Nhưng báo cáo phát hiện index đang có thể ăn cả `.venv`, benchmark dataset và `target`, gây nhiễu retrieval.

## Fix P0

Index scope mặc định chỉ gồm:

```text
workspace members
source folders
configuration
tests
documentation liên quan
```

Ignore:

```text
.git/
.wind/
target/
node_modules/
.venv/
venv/
dist/
build/
coverage/
benchmark_runs/
benchmark datasets
```

Hỗ trợ `.windignore`.

## Incremental refresh

Không scan full repo sau mỗi mutation.

Sử dụng:

```text
content hash
changed files
dependency neighborhood
generation
```

để update.

## CLI status

```text
wind context status
```

hoặc tích hợp vào:

```text
wind doctor
```

để báo:

```text
Index: READY
Files: 921
Symbols: 8,405
Generation: 183
```

---

# PHASE 10 — SESSION / RESUME / RECOVERY UX

Backend durability hiện là một điểm mạnh, nhưng CLI phải expose đúng.

## Mục tiêu

Người dùng có thể đóng terminal giữa task rồi quay lại.

```text
wind
```

phát hiện session gần nhất:

```text
Previous session found.

Resume?
[Y/n]
```

Hoặc explicit:

```text
wind session ...
```

## Crash recovery

Nếu trước đó crash giữa model/tool:

```text
Recovered previous session.
1 interrupted model request detected.
0 unsafe tool operations replayed.
```

Đặc biệt giữ nguyên invariant:

```text
side effect không bao giờ blind replay
```

Tool pipeline hiện đã có cơ chế persist trước side effect và chuyển operation thành `OUTCOME_UNKNOWN` nếu crash giữa execution/receipt.

---

# PHASE 11 — `wind doctor` THÀNH SUPPORT TOOL CHÍNH

`doctor` hiện đã tồn tại.

Nên nâng nó thành cổng kiểm tra deployment chính.

```powershell
wind doctor
```

check:

```text
Binary
Version
Runtime root
Workspace
Config
Provider config
Credential
Model availability
SQLite
Schema version
Intelligence index
Git
Sandbox
Process isolation
Network policy
Logs
```

Output:

```text
Wind Doctor

[PASS] Binary
[PASS] Workspace
[PASS] Storage
[PASS] OpenRouter credential
[PASS] Model
[PASS] Code intelligence
[PASS] Sandbox

READY
```

Machine-readable:

```powershell
wind --json doctor
```

## Rule

Nếu `doctor` báo READY thì:

```text
wind
```

phải khởi động được.

Đây nên trở thành invariant test.

---

# PHASE 12 — ERROR UX VÀ EXIT CODE

Architecture có error taxonomy rồi, nhưng product CLI cần mapping rõ.

Ví dụ:

```text
0  success
2  usage / contract
10 configuration
11 credentials
12 provider
20 workspace
21 approval
22 sandbox
30 task failed
31 verification failed
70 internal
```

Không nhất thiết dùng đúng các số này; quan trọng là khóa contract.

## Error rendering

Không:

```text
Error: RuntimeError(...)
Caused by ...
```

mặc định.

Thay bằng:

```text
Provider authentication failed.

Provider: OpenRouter
Credential: OPENROUTER_API_KEY

Run:
    wind auth set openrouter
```

Stack/backtrace chỉ:

```text
wind --debug
```

hoặc log.

---

# PHASE 13 — LOGGING VÀ DEBUGGING

## User output

stdout:

```text
progress
result
approval
```

stderr:

```text
warnings
errors
```

## Internal logs

```text
%LOCALAPPDATA%\WindAgent\logs\
```

hoặc `.wind/runtime/logs` tùy scope.

## Debug

```powershell
wind --debug run "..."
```

phải có:

```text
correlation_id
session_id
turn_id
model_request_id
tool_operation_id
```

để truy vết end-to-end.

Không expose credential.

---

# PHASE 14 — PERFORMANCE PASS

Không tối ưu core mù.

Đo trước:

```text
startup latency
first model request latency
context build latency
index latency
tool dispatch latency
verification latency
total wall time
model/tool call count
tokens
```

Báo cáo hiện vẫn chỉ ra khoảng cách latency với OpenCode và yêu cầu benchmark lại sau P15–P21.

## Target ban đầu

Cold startup:

```text
< 1.5 s trước network/model
```

Warm startup:

```text
< 500 ms
```

Không refresh toàn bộ index nếu workspace generation không đổi.

Không chạy expensive intelligence trước khi biết task cần gì.

---

# PHASE 15 — RELEASE PACKAGING

## MVP distribution

Tôi ưu tiên:

```text
GitHub Release
 ├── wind-windows-x64.zip
 │    └── wind.exe
 ├── install.ps1
 └── SHA256SUMS
```

Chưa cần MSI.

CLI tool dạng này dùng ZIP + PowerShell installer đơn giản và dễ debug hơn MSI.

## Release command

```powershell
irm <install-script> | iex
```

có thể làm sau khi security/release pipeline ổn định.

Trước mắt nên hỗ trợ:

```powershell
.\install.ps1
```

từ release package.

## Version

```text
wind 0.1.0
```

Tất cả binary/schema/runtime phải expose version rõ ràng.

---

# PHASE 16 — WINDOWS ACCEPTANCE SUITE

Đây là gate quan trọng nhất.

Test phải chạy trên Windows sạch.

## AC-01 Installation

```text
install.ps1
Get-Command wind
wind --version
```

PASS.

## AC-02 Doctor

```text
wind doctor
```

PASS.

## AC-03 First run

```text
wind
```

mở REPL.

## AC-04 Real provider

```text
wind run "respond with READY"
```

PASS.

## AC-05 Read repository

Agent đọc đúng project.

## AC-06 Coding

Agent:

```text
read
plan
modify
verify
```

thành công.

## AC-07 Approval

Mutation yêu cầu approval đúng.

## AC-08 Cancellation

Ctrl+C hoặc:

```text
wind cancel ...
```

không corrupt state.

## AC-09 Resume

Đóng terminal giữa task → chạy `wind` lại → recovery đúng.

## AC-10 Crash safety

Không replay mutation không xác định.

## AC-11 Path safety

Không ghi ngoài workspace.

## AC-12 JSON

```text
wind --json ...
```

parse được.

## AC-13 CMD

Chạy được trong:

```text
cmd.exe
```

## AC-14 PowerShell

Chạy được trong:

```text
powershell.exe
pwsh.exe
```

---

# PHASE 17 — RELEASE GATE

Trước khi gọi Wind Agent CLI là hoàn thiện:

```text
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo build --workspace --locked
cargo test --workspace --locked --all-features
wind deps check
wind schema check
```

sau đó:

```text
CLI acceptance
Windows security
Crash recovery
Real provider smoke
Installation smoke
```

Tất cả PASS.

---

# NHỮNG VIỆC KHÔNG NÊN LÀM TRƯỚC CLI MVP

## Rust ↔ Python IPC

Báo cáo xác nhận IPC production hiện chưa tồn tại, trong khi intelligence thực tế đã chạy bằng Rust.

Tôi **không đề xuất làm IPC trước**.

Nó không phải blocker để:

```text
wind
```

trở thành coding CLI.

Nếu thêm IPC bây giờ sẽ mở thêm:

```text
process lifecycle
heartbeat
handshake
protocol compatibility
restart policy
crash recovery
distribution Python runtime
```

mà không trực tiếp cải thiện mục tiêu CLI.

## Tách wind-adapters

`wind-adapters` hiện lớn, nhưng đây là maintainability debt chứ không phải blocker của CLI.

Để sau productionization.

## Loại bỏ core → platform

Ba dependency này chưa đẹp về Clean Architecture, nhưng hệ thống đã test và hoạt động.

Không nên refactor nó trước release CLI.

## Multi-agent

Database đã chuẩn bị schema nhưng runtime chủ yếu single-agent.

Không cần multi-agent cho CLI v1.

## Long-term memory

Working set hiện task-scoped.

Điều này đủ cho MVP coding agent.

Không nên đưa memory dài hạn vào critical path.

---

# THỨ TỰ THỰC HIỆN ĐỀ XUẤT

```text
P22  CLI contract
 ↓
P23  wind.exe + global PATH
 ↓
P24  runtime/workspace bootstrap
 ↓
P25  first-run + provider + secrets
 ↓
P26  default `wind` interactive UX
 ↓
P27  coding/approval UX
 ↓
P28  intelligence index hardening
 ↓
P29  session/resume/recovery
 ↓
P30  doctor/errors/logging
 ↓
P31  performance
 ↓
P32  packaging/release
 ↓
P33  Windows full acceptance
```

---

# DEFINITION OF DONE

Wind Agent được coi là CLI MVP hoàn thiện khi một Windows machine mới có thể:

```powershell
# install
.\install.ps1

# new terminal
cd D:\SomeProject

# verify
wind doctor

# interactive
wind

# coding task
wind run "analyze this project, fix the bug and run the relevant tests"
```

và agent có thể:

```text
detect workspace
        ↓
load configuration
        ↓
resolve credential
        ↓
load model
        ↓
build code intelligence
        ↓
understand task
        ↓
retrieve context
        ↓
call model
        ↓
execute tools
        ↓
request approval when necessary
        ↓
modify source
        ↓
verify
        ↓
persist session
        ↓
return result
```

mà người dùng **không cần Cargo, không cần biết crate nào, không cần chạy script nội bộ và không cần tự quản SQLite/runtime state**.

Đó mới là ranh giới giữa một architecture/runtime đang phát triển và một công cụ CLI có thể sử dụng hàng ngày.
