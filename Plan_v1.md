Đã đủ thông tin để chốt kế hoạch. Tôi sẽ lấy audit hiện tại làm baseline, đồng thời áp dụng kiến trúc trong file cho **Wind Studio + Recording Window + WGC/NVENC/WASAPI**. File cũng có một điểm tôi đồng ý mạnh: editor nên nằm sau adapter/structured API thay vì để Agent Core phụ thuộc trực tiếp vào Code-OSS internals; recording dùng cửa sổ riêng để tránh lộ API key, logs, approval dialog và dữ liệu nội bộ. 

Có hai điều tôi sẽ điều chỉnh trong yêu cầu của bạn:

* `decider-2B v10 sinh action trực tiếp` → **được**, nhưng “trực tiếp” nghĩa là model sinh `click/type/scroll/hotkey/...` ngay, sau đó action vẫn phải đi qua Policy Engine → Broker. Không cho model bypass broker và gọi Win32 input trực tiếp.
* Kiến trúc Broker thay AppContainer là khả thi cho WindAgent, nhưng **Policy Engine không phải OS sandbox**. Nếu cho arbitrary executable chạy tự do, Broker không thể đảm bảo process đó không tự mở socket/đụng tài nguyên ngoài ý muốn. Vì vậy giai đoạn đầu phải giữ nguyên nguyên tắc: typed tools + known executables, shell deny mặc định, system tools deny. Không được biến việc bỏ AppContainer thành unrestricted process execution.

# WindAgent Product Completion Plan

## Mốc sản phẩm

Toàn bộ roadmap chia thành 4 mốc:

```text
M1 — DESKTOP_CODING_ALPHA
Desktop usable product
Goal → Agent → code/tools → verify → result

M2 — COMPUTER_USE_ALPHA
Vision browser + Windows desktop control

M3 — VIDEO_PRODUCTION_ALPHA
Wind Studio + recording + DaVinci

M4 — COURSE_AND_FILM_ALPHA
2 workflow thực tế hoàn chỉnh
```

Self-modification chưa nằm trong M1–M4.

---

# PHASE 00 — Baseline, contracts và kiến trúc đích

### Mục tiêu

Không viết feature mới trước khi biến audit hiện tại thành baseline có thể kiểm chứng.

### Công việc

Giữ:

```text
HEAD audit baseline:
df83f940be90b21c2802b9df7e49e3885aa353f8
```

Tạo architectural contracts cho:

```text
Mission API
Capability API
Policy API
Execution Broker API
Router API
Computer Action API
Recorder API
Audit Event API
```

Chuẩn hóa dependency:

```text
Desktop
   ↓
Mission API
   ↓
Runtime
   ↓
Capability API
   ↓
Policy
   ↓
Execution Broker
   ↓
Physical adapters
```

Không cho:

```text
Agent → filesystem adapter
Agent → Win32
Agent → browser process
Agent → network
Agent → policy storage
```

### Deliverable

```text
docs/architecture/
├── desktop-runtime.md
├── mission-contract.md
├── capability-api.md
├── security-boundary.md
├── execution-broker.md
├── router-contract.md
├── computer-use.md
└── recording.md
```

### Gate

```text
G1 cargo check --workspace --locked
G2 architecture dependency tests
G3 current regression baseline recorded
G4 Windows environment report
G5 no regression beyond known baseline
```

### PASS

Có một architecture source-of-truth duy nhất.

---

# PHASE 01 — Sửa Desktop Mission Contract

Đây là blocker đầu tiên.

### Vấn đề hiện tại

```text
Desktop
→ task_create(goal)
→ CREATED
→ STOP
```

### Thiết kế mới

Không dùng hidden `execute=true`.

```text
TaskCreate
→ lifecycle only

TaskExecute
→ execute existing task

MissionSubmit
→ create + accept execution atomically
```

Desktop chỉ dùng:

```text
mission_submit()
```

Response:

```rust
MissionAccepted {
    session_id,
    task_id,
    operation_id,
    state,
}
```

### Atomicity

Không được xảy ra:

```text
task created
+
execution not accepted
+
desktop thinks task is running
```

Nếu execution acceptance fail:

```text
MissionSubmit = explicit failure
```

### Test

Unit:

```text
create != execute
execute requires task
mission_submit creates + executes
```

Integration:

```text
Desktop Core
→ named pipe
→ wind-host
→ RuntimeControl
→ execution queue
```

Real test:

```text
Launch desktop
Enter simple coding goal
Submit
Observe operation_id
Observe worker claimed operation
```

Không fake client.

### Exit

Bare Desktop goal thực sự đi vào `CodingLoop`.

---

# PHASE 02 — Durable Execution Correctness

Sửa các defect có thể gây execution sai sau restart.

### 2.1 Durable workspace

Loại bỏ:

```text
in-memory workspace map
→ fallback root
```

Task/session phải persist:

```text
workspace_id
workspace_root
canonical_path
created_at
```

Khi execute:

```text
task
 ↓
durable workspace
 ↓
canonicalize
 ↓
validate
 ↓
execute
```

Nếu không tìm được:

```text
WORKSPACE_UNRESOLVED
```

Không fallback.

### 2.2 Verifier error propagation

Phân biệt:

```rust
Completed
Denied
LaunchFailed
TimedOut
Cancelled
```

Sandbox/broker denial phải hiện:

```text
executed = false
reason = POLICY_DENIED
```

Không còn:

```text
exited None state=""
```

### 2.3 Recovery

Loại bỏ các pattern critical:

```rust
let _ = ...
if let Ok(...) { ... }
```

đối với durable state transition.

Recovery failure phải:

```text
surface error
record audit event
mark degraded/unhealthy
```

### 2.4 Terminal commit

Worker không được coi job hoàn tất nếu terminal delivery chưa commit.

### Real acceptance

```text
start task
kill wind-host
restart
resume
verify same workspace
finish
```

Sau đó:

```text
kill between external effect and commit
restart
verify no duplicate effect
```

### Exit

Crash/restart không làm task:

* mất workspace;
* chạy project khác;
* duplicate external effect;
* mất terminal state.

---

# PHASE 03 — Capability + Policy + Execution Broker

Đây là phase thay AppContainer.

Kiến trúc chính xác:

```text
Main Agent
    ↓
Capability API
    ↓
Policy Engine
    ↓
Execution Broker
 ┌────┬──────┬──────┬────────┬─────────┐
File Process Network Browser Desktop
    ↓
Physical world
    ↓
Audit Log
```

## 3.1 Capability API

Agent không nhìn thấy implementation.

Ví dụ:

```text
file.read
file.write
process.run_typed
network.provider_request
browser.action
desktop.action
remote.publish
```

---

## 3.2 Policy Engine

Decision:

```rust
ALLOW
DENY
REQUIRE_APPROVAL
```

Decision phải kèm:

```text
rule_id
capability
resource
reason
risk
approval_requirement
```

---

## 3.3 File Broker

Canonicalize mọi path trước policy.

Policy:

```text
workspace read/write       ALLOW
explicit user dirs         ALLOW
normal user files read     ALLOW
sensitive dirs             DENY
all other writes           DENY
```

Sensitive zones phải định nghĩa cụ thể:

```text
credential stores
browser credential DB
SSH keys
Windows security data
WindAgent policy
WindAgent audit storage
system directories
```

Chống:

```text
../ traversal
junction escape
symlink/reparse escape
alternate data stream
case/path alias tricks
```

---

## 3.4 Process Broker

Không có generic:

```text
cmd.exe /C <anything>
powershell <anything>
```

mặc định.

Có:

```text
cargo.build
cargo.test
git.status
git.diff
node.test
npm.build
ffmpeg.probe
```

Known executable policy có:

```text
binary
allowed args
cwd
environment
timeout
resource limit
network classification
```

Có thể bổ sung Windows Job Object để:

```text
kill process tree
limit child processes
limit runaway process
```

Đây là containment bổ sung, không phải AppContainer.

---

## 3.5 Network Broker

Provider traffic:

```text
Router
→ Network Broker
→ provider domain
```

Browser:

```text
Browser Broker
→ browser-owned traffic
```

Generic process network:

```text
DENY_DEFAULT
```

Cần lưu ý: policy application-level **không thể chứng minh arbitrary native process không mở network**. Vì vậy alpha chỉ cho typed executables được kiểm soát.

---

## 3.6 Append-only Audit

Agent không có capability:

```text
audit.write
audit.delete
policy.write
```

Audit record:

```text
timestamp
session
task
actor
capability
request digest
policy decision
approval
effect
result
previous_hash
hash
```

Có hash chain.

### Exit

Toàn bộ file/process/network/browser/desktop effects phải đi qua Broker.

---

# PHASE 04 — Approval System

Desktop phải trở thành security control surface.

### UI

Khi policy trả:

```text
REQUIRE_APPROVAL
```

Desktop hiển thị:

```text
Agent muốn làm gì?
Resource nào?
Command/action nào?
Tác động?
Reason?
Allow once
Allow for task
Deny
```

Remote effect:

```text
send
publish
delete
remote write
```

luôn approval theo policy bạn đã chốt.

### Security invariant

Agent:

```text
không tự approve
không sửa policy
không sửa audit
```

### Test thật

Agent thử:

```text
delete remote resource
```

Không có approval:

```text
DENIED / WAITING_APPROVAL
```

Approve:

```text
execute exactly once
```

---

# PHASE 05 — Router trở thành owner duy nhất của Provider Reliability

Runtime không retry provider nữa.

```text
WindRuntime
     ↓
Router
     ├── model selection
     ├── key selection
     ├── retry
     ├── backoff
     ├── rate-limit handling
     ├── fallback
     ├── circuit breaker
     ├── health
     └── quota accounting
          ↓
       Provider
```

## Provider đầu tiên

```text
OpenRouter
Google AI Studio
```

Google native adapter phải được implement thật.

### Multi-key

```text
Provider
 ├── Key A
 ├── Key B
 └── Key C
```

Key state:

```text
healthy
rate_limited_until
quota_exhausted
disabled
invalid
```

Google quota có thể được group theo quota identity nếu nhiều key không độc lập.

### Retry rule

Không retry mù.

Phân loại:

```text
429
5xx
timeout
connection
invalid auth
context length
bad request
provider malformed response
```

Ví dụ:

```text
429
→ same key wait OR next independent key

401
→ disable key

400 context
→ no blind retry

5xx
→ bounded retry/fallback
```

### Exit

Có live acceptance cho cả OpenRouter và Google AI Studio.

---

# PHASE 06 — Credential / Secret Storage mới

Không dùng Windows Credential Manager làm dependency bắt buộc.

Tôi đề xuất:

```text
SQLite
+
DPAPI encrypted secret blobs
```

Tức secret nằm trong DB/file như bạn muốn nhưng encrypted bằng Windows user-bound encryption.

Schema:

```text
provider_credentials
├── provider_id
├── key_id
├── ciphertext
├── created_at
├── enabled
└── metadata
```

Không lưu plaintext.

Nếu encryption key cũng nằm cạnh DB thì gần như chỉ là obfuscation; vì vậy không nên tự tạo AES key rồi lưu cùng file.

### Desktop UI

```text
Providers
  OpenRouter
    + Add key
    Test
    Enable/disable

  Google AI Studio
    + Add key
    Test
```

API key chỉ hiển thị:

```text
••••••••abcd
```

### Exit

Restart Windows/app:

```text
credentials persist
provider connects
plaintext never appears in logs
```

---

# PHASE 07 — Desktop Product Shell

Đến đây mới hoàn thiện Desktop ở mức sản phẩm bạn chọn: **1B**.

Các màn hình:

```text
Home
Projects
Missions
Agent
Providers
Approvals
Activity/Audit
Settings
Recording
```

Mission view:

```text
Goal
Status
Current step
Tool actions
Approvals
Model/provider
Verification
Final result
Files changed
```

### Không expose internals mặc định

Người dùng không nên phải hiểu:

```text
task lifecycle
queue lease
provider dispatch
worker heartbeat
```

Có Developer View riêng.

---

# PHASE 08 — DESKTOP_CODING_ALPHA Acceptance

Đây là gate lớn đầu tiên.

Scenario thật:

```text
Install WindAgent
↓
Open Desktop
↓
Add OpenRouter/Google key
↓
Select existing project
↓
"Fix this bug and run the tests"
↓
Agent reads project
↓
edits
↓
runs typed tools
↓
verification
↓
result shown
```

Phải test cả:

```text
restart host
restart desktop
provider timeout
429
bad API key
process denial
user approval
test failure
repair
cancel
```

### Gate bắt buộc

```text
G1 build PASS
G2 unit/component PASS
G3 integration PASS
G4 Windows real acceptance PASS
G5 full regression PASS
```

Sau phase này mới được tuyên bố:

```text
DESKTOP_CODING_ALPHA
```

---

# PHASE 09 — Computer Use Core + decider-2B v10

Tạo capability độc lập:

```text
computer.observe
computer.act
```

Observation:

```text
screenshot
screen size
active window
cursor position
optional accessibility metadata
```

Action schema:

```rust
Click(x, y)
DoubleClick(x, y)
Move(x, y)
Scroll(dx, dy)
Type(text)
Key(key)
Hotkey(keys)
Wait(ms)
```

decider-2B:

```text
Screenshot
    ↓
decider-2B v10
    ↓
ComputerAction
    ↓
Policy Engine
    ↓
Desktop/Browser Broker
    ↓
Win32 input
```

Model **trực tiếp chọn action**, đúng yêu cầu của bạn.

Nhưng Broker vẫn validation:

```text
coordinates valid?
window allowed?
action permitted?
sensitive UI?
approval needed?
```

### Safety

Emergency stop:

```text
Ctrl+Shift+Esc-style Wind hotkey
Stop Computer Control
```

và hard action budget/task.

---

# PHASE 10 — Vision Browser

Không lấy DOM/CDP làm primary controller.

### Browser lifecycle

WindAgent tạo profile riêng:

```text
AppData/WindAgent/browser-profiles/default/
```

Lần đầu:

```text
Launch Edge/Chrome
↓
user login manually
↓
profile persisted
```

WindAgent không đọc password/cookie secret trực tiếp.

Sau đó:

```text
launch same profile
→ preserve login/session
```

### Vision loop

```text
capture browser window
↓
decider
↓
click/type/scroll
↓
capture next frame
```

Browser Broker sở hữu:

```text
start
stop
focus
resize
capture
input
profile selection
```

### Acceptance

Thực hiện trên website thật:

```text
open
navigate
search
login-state reuse
fill form
scroll
download
upload
multi-tab
recover from popup
```

Không dùng fixture để PASS G4.

---

# PHASE 11 — Windows Desktop Computer Use

Mở rộng Computer Use ra ứng dụng Windows.

Test:

```text
Notepad
Explorer
terminal
WindAgent itself
DaVinci later
Unreal later
```

Phải xử lý:

```text
DPI scaling
multi-monitor
window movement
focus
modal dialogs
UAC boundary
lost window
resolution changes
```

UAC/system surface:

```text
DENY
```

### Exit

`COMPUTER_USE_ALPHA`.

---

# PHASE 12 — Wind Studio

Ở đây tôi đề xuất **không lấy external VS Code làm coding environment chính**.

Theo file của bạn, Wind Studio nên dựa trên Code-OSS Workbench, với boundary adapter riêng thay vì cho WindAgent Core import trực tiếp internals của VS Code. 

Kiến trúc:

```text
WindAgent Desktop
      ↓
Wind Studio
      ↓
Code-OSS Workbench
      ↓
wind_editor_adapter
      ↓
WindAgent Capability API
```

Các API:

```text
open_file
reveal_range
select_range
show_diff
show_problem
focus_editor
open_terminal
run_task
```

Agent sửa file vẫn qua File Broker.

Editor chỉ là visualization/control surface.

### External VS Code

Vẫn có thể mở VS Code thật bằng Desktop Computer Use để compatibility test.

Nhưng workflow tutorial mặc định nên dùng Wind Studio.

---

# PHASE 13 — Recording Engine

File bạn đưa đã xác định hướng hợp lý: Recording Window riêng, target bằng HWND và WGC, để API key, logs, prompt hệ thống và approval UI không xuất hiện trong video. 

Pipeline:

```text
Windows Graphics Capture
        ↓
GPU frames
        ↓
NVENC
        ↓
MKV segmented
```

Audio:

```text
WASAPI Loopback → Track 1
Microphone      → Track 2
```

Target:

```text
1920×1080
60 FPS
```

### Recording source

Hỗ trợ:

```text
Wind Studio Recording Window
specific external HWND
monitor
```

Default tutorial dùng Window capture.

### Crash safety

```text
segment_001.mkv
segment_002.mkv
...
```

Không để crash 1 lần mất toàn bộ recording.

### Export

```text
MKV
→ remux
→ MP4
```

---

# PHASE 14 — Recording Mode + Timeline

Wind Studio có:

```text
Normal Mode
Recording Mode
```

Recording mode:

```text
fixed layout
large code font
large terminal font
fixed zoom
no notifications
no agent internals
no sensitive UI
```

File đã mô tả chính xác hướng này. 

Mỗi agent action ghi timeline:

```json
00:03 open_file
00:08 reveal_range
00:14 code_change
00:31 run_command
00:43 browser_action
```

Artifact:

```text
recording.mkv
timeline.json
session.json
```

Timeline sau này dùng cho dựng video.

---

# PHASE 15 — DaVinci Resolve Integration

Unity và Blender được loại khỏi roadmap.

DaVinci là external application nên dùng:

```text
Desktop Computer Use
+
optional structured integration nếu API đủ ổn định
```

Capability:

```text
davinci.import_media
davinci.create_timeline
davinci.place_clip
davinci.trim
davinci.add_transition
davinci.add_audio
davinci.export
```

Ưu tiên:

```text
structured/API
↓ fallback
desktop vision
```

Không click bằng vision nếu có API ổn định.

### Acceptance

```text
import WindAgent recording
→ create timeline
→ trim
→ add intro/outro
→ export MP4
```

---

# PHASE 16 — Meshy API

Pipeline thứ hai:

```text
User prompt
↓
Meshy API
↓
3D asset
↓
download
↓
validate
↓
Unreal import
```

Qua Network Broker.

Remote create/delete phải áp policy approval tương ứng.

### Asset validation

Trước Unreal:

```text
format
size
textures
materials
skeleton
scale
metadata
```

Một điểm cần lưu ý khi bỏ Blender: nếu Meshy trả asset cần conversion/cleanup mà Unreal không import tốt, phải có **Asset Preparation Tool** nhỏ thay vì lén đưa Blender trở lại dependency.

---

# PHASE 17 — Unreal Engine

Unreal control chia hai tầng:

```text
Structured Unreal integration
↓
Desktop CUA fallback
```

Structured:

```text
launch project
import asset
spawn actor
set transform
apply material
run commandlet
render
```

Vision dành cho những editor operation chưa có adapter.

### Acceptance

```text
Meshy asset
↓
import Unreal
↓
create scene
↓
place asset
↓
camera
↓
lighting
↓
render/record
```

---

# PHASE 18 — COURSE Workflow Acceptance

Workflow đầu tiên:

```text
User:
"Tạo video hướng dẫn xây agent X"

        ↓

WindAgent plans episode
        ↓
opens Wind Studio/browser
        ↓
writes code
        ↓
runs and verifies
        ↓
explains/demo
        ↓
records 1080p60
        ↓
timeline metadata
        ↓
DaVinci
        ↓
edit
        ↓
export MP4
```

Không cần self-modification.

Acceptance phải chạy **một project thực**, không demo fixture.

---

# PHASE 19 — FILM Workflow Acceptance

```text
Prompt
↓
Meshy
↓
asset
↓
Unreal
↓
scene
↓
animation/camera
↓
render / record
↓
DaVinci
↓
edit
↓
export
```

Test ít nhất:

```text
1 asset
multi-asset
texture
camera
lighting
render
DaVinci edit
final export
```

---

# PHASE 20 — Product Hardening

Sau khi hai workflow chạy thật.

Bao gồm:

```text
installer
upgrade
rollback
data migration
crash recovery
resource cleanup
provider diagnostics
browser profile backup
recording recovery
audit verification
performance
GPU memory
disk pressure
long-running session
```

Soak tests:

```text
2 hours coding
4 hours computer use
2 hours recording
large project
provider interruptions
host restart
```

---

# PHASE 21 — Self-improvement / Beta Branch

Chỉ bắt đầu sau khi:

```text
Desktop PASS
Computer Use PASS
Course workflow PASS
Film workflow PASS
```

Thiết kế:

```text
main
  ↑ user-approved promotion
beta
  ↑
agent modifications
```

Flow:

```text
Agent proposes improvement
↓
beta branch/worktree
↓
build
↓
tests
↓
real acceptance
↓
report
↓
USER APPROVAL
↓
promote
```

Agent không được:

```text
modify security policy
modify audit
disable tests
promote itself
modify main directly
```

---

# Quy tắc nghiệm thu áp dụng cho mọi phase

Từ đây tôi khuyên WindAgent có một quy tắc cứng:

```text
CODE EXISTS     ≠ COMPLETE
UNIT PASS       ≠ COMPLETE
FIXTURE PASS    ≠ COMPLETE
MOCK PASS       ≠ COMPLETE
BUILD PASS      ≠ COMPLETE
```

Một phase chỉ `PASS` khi đủ:

```text
G1 — BUILD
G2 — UNIT / COMPONENT
G3 — INTEGRATION
G4 — REAL WINDOWS ACCEPTANCE
G5 — REGRESSION
```

Nếu external dependency chưa test được:

```text
BLOCKED
```

không phải:

```text
PASS
```

---

# Thứ tự thực hiện cuối cùng

```text
P00 Architecture baseline
 ↓
P01 Desktop Mission Contract
 ↓
P02 Durable Execution
 ↓
P03 Capability/Policy/Broker
 ↓
P04 Approval
 ↓
P05 Router
 ↓
P06 Credentials
 ↓
P07 Desktop UX
 ↓
P08 DESKTOP_CODING_ALPHA
 ─────────────────────────── PRODUCT MILESTONE 1

 ↓
P09 decider-2B / Computer Use Core
 ↓
P10 Vision Browser
 ↓
P11 Windows Desktop Control
 ─────────────────────────── PRODUCT MILESTONE 2

 ↓
P12 Wind Studio
 ↓
P13 Recording Engine
 ↓
P14 Recording Mode / Timeline
 ↓
P15 DaVinci
 ─────────────────────────── PRODUCT MILESTONE 3

 ↓
P16 Meshy
 ↓
P17 Unreal
 ↓
P18 COURSE acceptance
 ↓
P19 FILM acceptance
 ─────────────────────────── PRODUCT MILESTONE 4

 ↓
P20 Hardening
 ↓
P21 Self-improvement
```

Tôi đặc biệt **không khuyến nghị chạy song song P09–P19 khi P08 chưa PASS**. Audit hiện tại cho thấy chính việc có nhiều capability/crate trước khi production path được chứng minh đã tạo ra tình trạng “code có nhưng product chưa chạy”. Roadmap mới nên khóa feature expansion tại từng milestone.
