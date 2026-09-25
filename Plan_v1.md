# Plan v1 — lộ trình sản phẩm WindAgent

> **Trạng thái tài liệu: đề xuất (proposal), không phải bản mô tả hiện trạng.**
>
> File này là bản đề xuất kiến trúc sản phẩm vNext. Nó **không** mô tả code
> đang chạy. Để biết repo thật sự đang gì, đọc
> [`README.md`](README.md), [`ARCHITECTURE.md`](ARCHITECTURE.md) và
> [`cây_thư_mục.md`](cây_thư_mục.md).
>
> **Phần nào đã thực hiện:** luận điểm trung tâm của file này — capability-oriented
> owner, một writer cho mỗi state machine, mechanics tách khỏi domain, vertical
> feature dùng chung pattern — **đã được triển khai**. Cây thư mục hiện tại là
> kết quả của việc đó, chỉ khác tên: proposal gọi `capabilities/<id>/<crate>`,
> repo thực tế dùng `<vùng>/<tên-crate>/`. Xem bảng đối chiếu ở cuối file.
>
> **Phần nào còn nguyên đam:** web control plane, video editing engine, desktop
> automation mở rộng, và các phase 3–8 ở mục 19. Phần đã nghiệm thu thật được
> liệt kê trong [`SUPPORT_MATRIX.md`](SUPPORT_MATRIX.md).

Tôi đồng ý với hướng **Desktop-first**, nhưng cần sửa một giả định quan trọng:

> **Desktop là sản phẩm chính không có nghĩa Desktop phải chứa logic chính.**

Nếu đưa agent, browser, recording, Unreal, Blender… vào Tauri/Desktop process, WindAgent sẽ nhanh chóng thành một “god app” rất khó test và rất khó cho AI chỉnh sửa. Desktop nên là **Product Shell + UX authority**, còn execution phải nằm sau một API nội bộ ổn định. Điều này cũng phù hợp với phần tốt nhất của kiến trúc hiện tại: host/runtime đang là authority, còn desktop chỉ nên phát intent và hiển thị projection.

Tôi đề xuất xây **WindAgent vNext** theo kiến trúc dưới đây.

---

# 1. Kiến trúc mục tiêu

```text
┌─────────────────────────────────────────────────────────────┐
│                    WIND DESKTOP APP                         │
│                                                             │
│  Home     Missions     Agent      Projects      Settings    │
│                                                             │
│  Coding    Browser    Recording    Video    Film / 3D       │
│                                                             │
│  Approval Center │ Activity │ Artifacts │ Notifications     │
└──────────────────────────────┬──────────────────────────────┘
                               │
                    Typed Local Control API
                               │
                               ▼
┌─────────────────────────────────────────────────────────────┐
│                      WIND RUNTIME                            │
│                                                             │
│  ┌───────────────────────────────────────────────────────┐  │
│  │                 MISSION ENGINE                        │  │
│  │ goal │ state │ execution │ recovery │ cancellation   │  │
│  └────────────────────────┬──────────────────────────────┘  │
│                           │                                 │
│  ┌────────────────────────▼──────────────────────────────┐  │
│  │                   AGENT ENGINE                       │  │
│  │ planner │ context │ model │ tool-loop │ verifier     │  │
│  │ delegation │ worker │ budget                         │  │
│  └────────────────────────┬──────────────────────────────┘  │
│                           │                                 │
│  ┌────────────────────────▼──────────────────────────────┐  │
│  │               CAPABILITY PLATFORM                    │  │
│  │ registry │ permissions │ policy │ approval │ broker │  │
│  └────────────────────────┬──────────────────────────────┘  │
│                           │                                 │
│  ┌────────────────────────▼──────────────────────────────┐  │
│  │               EXECUTION PLATFORM                     │  │
│  │ process │ file │ network │ browser │ desktop │ GPU   │  │
│  │ resource lease │ sandbox │ audit │ receipt           │  │
│  └────────────────────────┬──────────────────────────────┘  │
└───────────────────────────┼─────────────────────────────────┘
                            │
        ┌───────────────────┼────────────────────┐
        ▼                   ▼                    ▼
   Model Router          Storage            Feature Packs
        │                                     │
 OpenRouter/etc                 ┌──────────────┼──────────────┐
                                │              │              │
                              Coding         Browser       Desktop
                                │
                   ┌────────────┼─────────────┐
                   ▼            ▼             ▼
               Recording    Video Edit     Film / 3D
                                             │
                                ┌────────────┼────────────┐
                                ▼            ▼            ▼
                             Blender       Unreal       Meshy
```

Điểm cốt lõi:

> **Agent không biết Unreal. Agent chỉ biết capability.**

Và:

> **Desktop không biết cách thao tác Blender. Desktop chỉ biết mission, state và feature UI.**

---

# 2. Chia hệ thống thành 6 khối lớn

Thay vì 37 crate khiến AI phải nhảy qua quá nhiều nơi, tôi sẽ làm cho repository có **6 mental model chính**.

## A. `desktop`

Đây là **sản phẩm người dùng nhìn thấy**.

```text
desktop/
├── shell/
├── pages/
│   ├── home/
│   ├── missions/
│   ├── agent/
│   ├── coding/
│   ├── browser/
│   ├── recording/
│   ├── video/
│   └── film/
├── components/
│   ├── approval/
│   ├── activity/
│   ├── artifact/
│   ├── timeline/
│   └── terminal/
├── state/
└── ipc/
```

Desktop chỉ được làm:

```text
User Intent
UI State
Presentation
Notifications
Approval interaction
Feature configuration
```

Không được:

```text
SQL
provider HTTP
process spawn
Win32 automation
agent state transition
Blender execution
Unreal control
```

---

# 3. `runtime` trở thành application kernel

Hiện `wind-runtime` đã là phần trung tâm của repository. :chatgpt-content-reference{index="1"}

Tôi sẽ làm nó rõ hơn rất nhiều:

```text
runtime/
├── mission/
│   ├── submit.rs
│   ├── lifecycle.rs
│   ├── worker.rs
│   ├── recovery.rs
│   └── projection.rs
│
├── agent/
│   ├── run.rs
│   ├── delegation.rs
│   └── agent_service.rs
│
├── capability/
│   ├── registry.rs
│   ├── dispatch.rs
│   └── permissions.rs
│
├── approval/
│   ├── service.rs
│   ├── resume.rs
│   └── revoke.rs
│
├── artifacts/
├── events/
├── diagnostics/
└── composition/
```

Quan trọng nhất:

```text
UI
 ↓
Mission API
 ↓
Runtime
 ↓
Capability API
```

Không được:

```text
UI → integration
UI → tool
UI → DB
Agent → Win32
Agent → PowerShell
Model → browser driver
```

---

# 4. Agent trở thành một subsystem, không phải toàn bộ WindAgent

Đây là thay đổi quan trọng.

Hiện tên dự án dễ khiến kiến trúc xoay quanh agent.

Tôi sẽ đổi tư duy thành:

```text
Wind Desktop Platform
        │
        ├── Agent Runtime
        ├── Recording Engine
        ├── Browser Engine
        ├── Desktop Automation
        ├── Media Engine
        └── Film Engine
```

Agent chỉ là **một orchestration subsystem**.

Agent Engine:

```text
agent/
├── planner/
├── context/
├── model/
├── execution_loop/
├── tools/
├── delegation/
├── verification/
└── memory/
```

Input:

```text
Goal
Constraints
Available capabilities
Workspace
Budget
Policy
```

Output:

```text
Actions
Artifacts
Events
Result
```

---

# 5. Capability Platform là điểm quan trọng nhất của kiến trúc mới

Nếu muốn sau này thêm:

- Browser;
- Desktop control;
- Recording;
- Blender;
- Unreal;
- video editing;
- research;
- Meshy;
- Unity;

mà không phải sửa agent core thì cần một chuẩn duy nhất.

Ví dụ:

```rust
trait Capability {
    fn descriptor(&self) -> CapabilityDescriptor;

    async fn execute(
        &self,
        request: CapabilityRequest,
        context: ExecutionContext,
    ) -> Result<CapabilityResult>;
}
```

Một capability descriptor có thể là:

```text
id
name
version

input_schema
output_schema

risk_level

permissions:
  - filesystem.read
  - filesystem.write
  - process.execute
  - network
  - desktop.control

resource_requirements:
  - gpu
  - browser
  - unreal

approval_policy

timeout

supports_cancel
supports_resume
```

Agent không cần biết backend.

Ví dụ:

```text
browser.navigate
browser.click
browser.extract

desktop.click
desktop.type
desktop.observe

recording.start
recording.stop

video.cut
video.export

blender.import_model
blender.render

unreal.open_project
unreal.spawn_actor
unreal.render_sequence
```

đều dùng chung một contract.

---

# 6. Feature Pack thay cho hàng loạt integration rời rạc

Đây là phần tôi sẽ thay khá mạnh.

Hiện repository có rất nhiều integration crate riêng và phần lớn chưa live. :chatgpt-content-reference{index="2"}

Thay vì:

```text
wind-integration-browser
wind-integration-desktop
wind-integration-vscode
wind-integration-unreal
wind-integration-unity
wind-integration-meshy
...
```

tôi muốn abstraction cấp cao hơn:

```text
features/
├── coding/
├── browser/
├── desktop-control/
├── recording/
├── video-editing/
└── film/
```

Mỗi feature có cấu trúc giống nhau:

```text
features/browser/
├── README.md
├── CAPABILITY.toml
│
├── domain/
├── application/
├── adapters/
├── runtime/
│
├── desktop/
│   └── panel/
│
└── tests/
    ├── unit/
    ├── integration/
    └── acceptance/
```

AI muốn sửa Browser chỉ cần đọc:

```text
features/browser/
```

thay vì phải đọc 15 crate.

Đây chính là triết lý **“gom để AI đọc tốt”** nhưng vẫn giữ boundary.

---

# 7. Coding nên là Reference Feature đầu tiên

Đừng bắt đầu lại bằng Blender hay Browser.

Hãy dùng Coding làm mẫu:

```text
features/coding/
├── workspace/
├── code_intelligence/
├── file_tools/
├── process_tools/
├── git/
├── verification/
└── desktop/
```

Một coding mission:

```text
User
 ↓
Desktop
 ↓
MissionService
 ↓
Agent
 ↓
coding.read_file
 ↓
coding.edit_file
 ↓
coding.run_test
 ↓
Verification
 ↓
Artifact
```

Nếu architecture này chạy tốt, các vertical feature khác chỉ việc copy pattern.

---

# 8. Web Control cũng là Feature Pack

```text
features/browser/
├── domain/
│   ├── page.rs
│   ├── target.rs
│   └── action.rs
│
├── runtime/
│   ├── observe.rs
│   ├── navigate.rs
│   ├── click.rs
│   ├── input.rs
│   └── download.rs
│
├── adapters/
│   ├── edge_cdp.rs
│   └── playwright.rs
│
└── controller/
    └── decider.rs
```

Sau này `decider-2B` có thể nằm ở:

```text
features/browser/controller/
```

và:

```text
features/desktop-control/controller/
```

Không đưa nó vào Agent Core.

Agent quyết định:

```text
Goal:
"download invoice"
```

Browser controller quyết định:

```text
click(x,y)
scroll
type
```

Đây là hai tầng decision khác nhau.

---

# 9. Desktop Automation tương tự

```text
features/desktop-control/
├── perception/
│   ├── accessibility.rs
│   ├── screenshot.rs
│   └── window_tree.rs
│
├── controller/
│   └── decider.rs
│
├── actions/
│   ├── click.rs
│   ├── keyboard.rs
│   ├── scroll.rs
│   └── window.rs
│
└── adapters/
    ├── uia.rs
    └── input.rs
```

Ưu tiên:

```text
UI Automation / Accessibility
           ↓ fallback
vision
           ↓ fallback
coordinates
```

không phải coordinate-first.

---

# 10. Recording nên trở thành Engine độc lập

Không làm recording thành agent tool implementation.

```text
features/recording/
├── capture/
│   └── wgc/
│
├── audio/
│   └── wasapi/
│
├── encoder/
│   └── nvenc/
│
├── muxer/
│   └── mkv/
│
├── session/
├── recovery/
└── export/
```

Agent chỉ thấy:

```text
recording.start
recording.pause
recording.resume
recording.stop
recording.export
```

Engine tự lo:

```text
WGC
WASAPI
NVENC
60 fps
segment
timestamps
audio synchronization
```

Như vậy Recording có thể chạy cả khi Agent không chạy.

---

# 11. Video Editing cũng nên là engine

Ví dụ:

```text
features/video-editing/
├── timeline/
├── media/
├── effects/
├── audio/
├── subtitles/
├── render/
└── ffmpeg/
```

Agent gọi:

```text
video.import
video.cut
video.trim
video.add_caption
video.add_audio
video.render
```

Không để LLM tự tạo raw `ffmpeg` command.

Nếu cần FFmpeg:

```text
Capability
   ↓
Video Engine
   ↓
validated render plan
   ↓
FFmpeg adapter
```

---

# 12. Film / 3D sẽ là Feature Pack cấp cao

Đây là nơi Unreal và Blender xuất hiện.

```text
features/film/
├── project/
├── storyboard/
├── assets/
├── characters/
├── scenes/
├── shots/
├── animation/
├── render/
│
├── blender/
│   ├── scene.rs
│   ├── model.rs
│   ├── animation.rs
│   └── adapter.rs
│
├── unreal/
│   ├── project.rs
│   ├── actor.rs
│   ├── level.rs
│   ├── sequencer.rs
│   └── adapter.rs
│
└── meshy/
```

Agent xử lý:

```text
"tạo cảnh thành phố lúc đêm"
```

Film Engine chuyển nó thành:

```text
FilmPlan
├── asset requirements
├── scene
├── cameras
├── lighting
├── animation
├── shots
└── render plan
```

Sau đó mới dispatch:

```text
Meshy
Blender
Unreal
```

Điều này rất quan trọng.

Không nên có:

```text
LLM → Unreal API
```

mà nên:

```text
LLM
 ↓
FilmPlan
 ↓
Film Engine
 ↓
Unreal Capability
 ↓
Unreal Adapter
```

---

# 13. Unreal nên dùng plugin bridge

Tôi không khuyên điều khiển Unreal chủ yếu bằng screen automation.

Nên có:

```text
Wind Runtime
     ↓
Unreal Capability
     ↓
Wind Unreal Bridge
     ↓
Unreal Editor Plugin
     ↓
UE API
```

Screen automation chỉ dùng cho những thứ API không expose.

Ví dụ:

```text
unreal.spawn_actor
unreal.import_asset
unreal.set_material
unreal.create_level
unreal.create_sequence
unreal.render_movie
```

sẽ ổn định hơn:

```text
click 824,493
click menu
wait
click...
```

---

# 14. Một Unified Event Model

Toàn WindAgent nên dùng một event vocabulary chung:

```text
MissionCreated
MissionStarted

AgentThinking
PlanCreated

CapabilityRequested
CapabilityStarted

ApprovalRequested
ApprovalGranted
ApprovalDenied

CapabilityCompleted
CapabilityFailed

ArtifactCreated

VerificationStarted
VerificationPassed
VerificationFailed

MissionCompleted
MissionFailed
MissionCancelled
```

Desktop chỉ subscribe event.

Ví dụ Browser, Recording, Unreal đều xuất cùng kiểu:

```text
CapabilityStarted
Progress
ArtifactCreated
CapabilityCompleted
```

UI không cần custom backend logic cho từng feature.

---

# 15. Artifact cũng phải thống nhất

Mọi feature tạo kết quả thông qua Artifact Store.

```text
Artifact
├── id
├── mission_id
├── capability_id
├── type
├── uri
├── mime
├── metadata
├── checksum
└── provenance
```

Ví dụ:

```text
code.patch
video.segment
video.final
image
3d.model
unreal.project
render.frame
render.movie
browser.download
report
```

Desktop chỉ cần một Artifact Browser chung.

---

# 16. Desktop UX nên tổ chức theo Project + Mission

Tôi sẽ không biến Desktop thành danh sách hàng chục công cụ.

Top-level:

```text
Home
Projects
Agent
Activity
Settings
```

Project có workspace:

```text
Project
│
├── Coding
├── Browser
├── Recording
├── Video
├── Film
│
├── Missions
├── Artifacts
└── History
```

Ví dụ project YouTube:

```text
Build Agent Episode 01
├── script
├── source code
├── browser research
├── recording
├── audio
├── video
└── final render
```

Một agent có thể orchestrate xuyên tất cả.

---

# 17. Repository tôi muốn cuối cùng

Tôi sẽ nhắm tới structure kiểu:

```text
WindAgent/
│
├── apps/
│   ├── desktop/
│   ├── host/
│   └── cli/
│
├── core/
│   ├── kernel/
│   ├── protocol/
│   ├── mission/
│   ├── events/
│   └── artifacts/
│
├── runtime/
│   ├── agent/
│   ├── runtime/
│   ├── execution/
│   ├── security/
│   └── composition/
│
├── infrastructure/
│   ├── storage/
│   ├── model/
│   ├── filesystem/
│   ├── process/
│   ├── network/
│   └── windows/
│
├── features/
│   ├── coding/
│   ├── browser/
│   ├── desktop-control/
│   ├── recording/
│   ├── video-editing/
│   └── film/
│
├── plugins/
│   ├── unreal/
│   └── blender/
│
├── sdk/
│   └── capability-sdk/
│
├── tests/
└── docs/
```

Đây sẽ dễ đọc hơn cấu trúc hiện tại rất nhiều.

---

# 18. Nhưng tôi không khuyên rewrite tất cả

Phần hiện tại đáng giữ:

```text
SQLite durability
MissionService
control execution
generation / lease
typed tool model
Policy
Approval
Execution Broker
Router
secret store
path authority
audit
verification
```

Báo cáo cho thấy đây chính là những phần mature nhất hiện tại. :chatgpt-content-reference{index="3"}

Tức là chúng ta đang nói đến:

> **architectural migration**, không phải clean-room rewrite.

---

# 19. Thứ tự phát triển tôi đề xuất

## Phase 0 — Architecture Reset

Không thêm feature.

Tạo:

```text
core/
runtime/
infrastructure/
features/
```

và dependency rules.

Migrate từng module nhưng giữ behavior.

Gate:

```text
full regression
architecture tests
no behavior change
```

---

## Phase 1 — Desktop Platform

Xây Desktop thành sản phẩm hoàn chỉnh trước:

```text
Host lifecycle
Mission API
Activity
Approval Center
Artifacts
Settings
Diagnostics
Crash/reconnect
Project management
```

Nhưng dùng scripted agent cũng được.

Acceptance:

```text
launch installer
create project
submit mission
observe activity
approve action
cancel mission
restart app
recover state
```

---

# 20. Phase 2 — Agent Core

Sau khi Desktop platform ổn:

```text
Agent Runtime
Model Router
Context
Planner
Tool loop
Verification
Delegation
```

Coding là reference implementation.

Acceptance:

```text
Desktop
 ↓
real model
 ↓
modify Rust project
 ↓
run test
 ↓
repair
 ↓
verify
 ↓
show result
```

---

# 21. Phase 3 — Capability SDK

Đây là phần giúp tăng tốc tất cả development sau đó.

Xây:

```text
Capability manifest
Capability registry
Capability runner
Permission model
Resource model
UI extension metadata
Acceptance SDK
```

Sau đó feature mới gần như chỉ cần:

```text
Feature
 ↓
Capabilities
 ↓
Adapters
 ↓
Tests
```

không sửa Agent.

---

# 22. Phase 4 — Computer Use

Hai feature:

```text
browser
desktop-control
```

Sử dụng:

```text
Accessibility
CDP
vision
decider-2B
```

Agent chỉ orchestration.

---

# 23. Phase 5 — Recording

Implement thật:

```text
WGC
WASAPI
NVENC
MKV segmentation
1080p60
```

và expose thành capabilities.

---

# 24. Phase 6 — Video Editing

Sau Recording mới làm:

```text
Timeline
Cut
Audio
Caption
Transition
Render
```

Lúc này WindAgent có thể:

```text
code
    ↓
record tutorial
    ↓
edit
    ↓
export
```

Đây đã là một product workflow hoàn chỉnh.

---

# 25. Phase 7 — Film / Blender / Unreal

Cuối cùng:

```text
Film Engine
 ↓
Asset pipeline
 ↓
Blender
 ↓
Unreal
 ↓
Sequencer
 ↓
Render
```

Một mission có thể là:

```text
"Tạo một đoạn phim 30 giây về robot đi trong thành phố."
```

Agent:

```text
Planner
 ↓
FilmPlan
 ↓
Asset capabilities
 ↓
Blender
 ↓
Unreal
 ↓
Sequencer
 ↓
Render
 ↓
Video Editing
 ↓
Final MP4
```

---

# 26. Phase 8 — Memory / Skills / Self-Evolution

Đây mới là lúc quay lại:

```text
Memory
Skills
Evaluation
Self-improvement
Beta self-modification
Promotion
Rollback
```

Hiện các capability này tồn tại nhưng chưa wiring vào product path. :chatgpt-content-reference{index="4"}

Đưa chúng lên trước sẽ chỉ tăng complexity.

---

# 27. Một nguyên tắc kiến trúc cực kỳ quan trọng

Mọi feature phải đi theo:

```text
Domain
  ↓
Application
  ↓
Capability
  ↓
Policy
  ↓
Broker
  ↓
Adapter
```

Ví dụ Unreal:

```text
Film Agent
 ↓
unreal.spawn_actor
 ↓
Capability API
 ↓
Policy
 ↓
Execution Broker
 ↓
Unreal Bridge
 ↓
Unreal Engine
```

Browser:

```text
Agent
 ↓
browser.click
 ↓
Capability API
 ↓
Policy
 ↓
Browser Broker
 ↓
CDP
```

Recording:

```text
Agent
 ↓
recording.start
 ↓
Capability API
 ↓
Resource Manager
 ↓
Capture Engine
```

Như vậy các tính năng hoàn toàn khác nhau nhưng kiến trúc giống nhau.

---

# 28. Kết quả quan trọng nhất: tốc độ phát triển

Kiến trúc cũ có xu hướng:

```text
Feature mới
 ↓
new crate
 ↓
domain
 ↓
adapter
 ↓
runtime
 ↓
control
 ↓
desktop
 ↓
test
 ↓
config
 ↓
capability manifest
```

AI phải hiểu rất nhiều repository.

Kiến trúc mới:

```text
features/<feature>/
     │
     ├── domain
     ├── capability
     ├── adapter
     ├── desktop
     └── acceptance
```

Core chỉ biết:

```text
CapabilityDescriptor
CapabilityRequest
CapabilityResult
Event
Artifact
```

Đây mới là thứ thực sự giúp **AI phát triển WindAgent nhanh hơn**.

---

## Kiến trúc tôi khuyên chốt

```text
                    WIND DESKTOP
                         │
                         ▼
                    MISSION API
                         │
                         ▼
                 ┌── WIND RUNTIME ──┐
                 │                  │
             Agent Engine      Mission Engine
                 │                  │
                 └───────┬──────────┘
                         ▼
                 CAPABILITY PLATFORM
                         │
                  Policy / Approval
                         │
                  Execution Broker
                         │
        ┌────────────────┼──────────────────┐
        ▼                ▼                  ▼
      Coding          Browser          Recording
                                           │
        ┌────────────────┼──────────────────┐
        ▼                ▼                  ▼
   Desktop Ctrl      Video Edit          Film
                                           │
                              ┌────────────┼────────────┐
                              ▼            ▼            ▼
                           Blender       Unreal       Meshy
```

Và nguyên tắc cấp cao là:

> **Desktop là Product. Runtime là Kernel. Agent là Orchestrator. Capability là API. Feature Pack là đơn vị phát triển. Adapter là nơi chạm thế giới bên ngoài.**

Tôi cho rằng kiến trúc này phù hợp với mục tiêu WindAgent hơn cấu trúc hiện tại và quan trọng nhất là nó giải quyết vấn đề bạn đang gặp: **repository lớn nhanh hơn tốc độ một người hoặc một coding agent có thể hiểu nó**.
---

## Đối chiếu: đề xuất trong file này vs. cây thư mục thật

Cây thư mục đã được chuyển theo đúng luận điểm của file này, chỉ khác tên
thư mục. `cây_thư_mục.md` là bản độc lập và chính xác.

| Đề xuất ở file này | Thực tế trong repo |
|---|---|
| `capabilities/agent/wind-agent` | `agent/wind-agent` |
| `capabilities/agent/session/wind-session` | `agent/session/wind-session` |
| `capabilities/intelligence/context/wind-context` | `agent/context/wind-context` |
| `capabilities/memory/wind-memory` | `agent/memory/wind-memory` |
| `capabilities/skills/wind-skills` | `agent/skills/wind-skills` |
| `capabilities/evolution/wind-evolution` | `agent/evolution/wind-evolution` |
| `capabilities/execution/wind-tooling` | `runtime/execution/wind-tooling` |
| `capabilities/workspace/wind-workspace` | `runtime/workspace/wind-workspace` |
| `capabilities/security/wind-security` | `runtime/security/wind-security` |
| `platform/*` (mechanics) | `infrastructure/platform/wind-platform` |
| `crates/wind-adapters` | `infrastructure/adapters/wind-adapters` (`legacy = true`) |
| `core/model/wind-model` | `services/router/wind-model` |
| `features/<pack>/…` | `features/{coding,browser,recording,research,film,desktop-control}/…` |
| Capability Platform (policy/approval/broker) | `runtime/security/wind-security`, `runtime/wind-runtime` |

Cột "một writer cho mỗi state machine / nhóm bảng" được hiện thực hoá bằng
`CAPABILITY.toml` mỗi owner một file, kiểm chứng bằng
`python scripts/generate-capability-catalog.py --check`.

## Còn lại (chưa có trong repo)

Các mục dưới đây trong file này vẫn là đề xuất, chưa có crate:

- web control plane (mục 8) — hiện chỉ có desktop + CLI + host
- video editing engine (mục 11) — `features/video/` không tồn tại
- desktop automation mở rộng (mục 9) — `wind-integration-desktop` chỉ có
  accessibility bridge + guarded coordinate fallback
- phase 3–8 ở mục 19 (Capability SDK, Computer Use, Recording, Video Editing,
  Film/Blender/Unreal, Memory/Skills/Evolution) — một phần đã có dưới tên khác
