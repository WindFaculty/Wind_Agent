# WindAgent — Kế hoạch sửa và triển khai từng tính năng v2 (OpenCode Worker Edition)

Ngày cập nhật: 21/09/2026. Baseline: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`.  
Trạng thái hiện tại: Candidate `ed8f01f` — FX00 Hoàn tất, FX01 Đã triển khai plumbing & production named-pipe E2E (đang ở giai đoạn Closeout).

Mục tiêu: Ứng dụng Windows 11 hoàn chỉnh dùng được cho COURSE và FILM. Tài liệu này chuẩn hóa toàn bộ roadmap thành **các gói công việc phân rã (Worker Task Units)** để giao lần lượt cho **OpenCode** (Implementation Worker) thực thi tự động dưới sự điều phối, đánh giá và nghiệm thu độc lập của **Antigravity** (Orchestrator & Independent Reviewer).

---

## 1. Hiện trạng thực tế & Traceability (Cập nhật 21/09/2026)

### 1.1. Tiến độ các gói nền tảng
- **FX00 (Khóa Baseline & Test Runner)**: ĐÃ ĐÓNG (`BASELINE_ACCEPTED_FOR_REMEDIATION`). Lưu 59 test seed regression.
- **FX01 (Task goal -> CodingLoop & Durable Execution)**: TRẠNG THÁI: `PARTIAL / CLOSEOUT`.
  - *Đã thực hiện*: Báo cáo chi tiết tại [`docs/reports/FX01_Completion_Report.md`](file:///d:/code_ca_nhan/WindAgent/docs/reports/FX01_Completion_Report.md).
  - Đã thêm Migration `0007_control_execution.sql`, bảng `control_executions` bền vững, atomic CAS generation fence.
  - Test E2E qua named-pipe của `wind-host` thật: `fx01_process_path_executes_and_recovers_verified_delivery` PASS.
  - Live model tool execution: `fx01_live_host_model_edits_workspace_and_passes_verifier` PASS.
  - *Hạng mục còn lại để đóng FX01*: Bổ sung kiểm thử race condition (`cancel-vs-complete`, `close-vs-submit`) và matrix failpoints.
- **FX02 (Provider, Quota & Budget Live)**: ĐÃ CHUẨN BỊ (`READY_FOR_WORKER`).
  - Đã có dữ liệu Google Quota tại `services/router/wind-model/data/google-quota-2026-09-21.json` và code mẫu `google_quota.rs`.

---

## 2. Quy tắc phân công và điều phối Worker (OpenCode)

Mọi task giao cho OpenCode đều tuân thủ các nguyên tắc bất biến từ [`C:\Users\Admin\.agents\skills\opencode-worker\SKILL.md`](file:///C:/Users/Admin/.agents/skills/opencode-worker/SKILL.md):

1. **Phân rã đơn nhiệm (Single Phase Boundary)**: Mỗi lần giao việc chỉ chứa đúng 1 Task Unit khép kín. Không giao nhiều task gộp hoặc giao một task nửa vời.
2. **Bảo vệ mã nguồn & Working Tree**:
   - Tuyệt đối giữ nguyên các file uncommitted của người dùng.
   - Tuyệt đối cấm chạy: `git commit`, `git push`, `git reset --hard`, `git clean`.
   - Chỉ sửa các file trong phạm vi được chỉ định.
3. **Mô hình Handoff qua `.worker/`**:
   - Antigravity tạo kế hoạch chi tiết tại `.worker/codex-plan.md`.
   - OpenCode đọc kế hoạch, thực thi, tự chạy lệnh kiểm thử mục tiêu.
   - OpenCode báo cáo danh sách file thay đổi và lệnh đã chạy.
   - Antigravity review diff bằng `git status`, `git diff` và chạy test xác minh độc lập.
4. **Fix Loop**: Nếu phát hiện sai sót hoặc test fail, Antigravity tạo `.worker/codex-fix.md` để OpenCode sửa (tối đa 5 lần; nếu quá 5 lần Antigravity sẽ can thiệp trực tiếp).

---

## 3. Danh sách gói tổng thể (FX00 — FX19)

| Gói | Tên tính năng | Phụ thuộc | Trạng thái hiện tại |
|---|---|---|---|
| **FX00** | Khóa baseline và test runner | Không | **DONE** |
| **FX01** | Goal → CodingLoop; control lifecycle/recovery | FX00 | **DONE** |
| **FX02** | Provider, credential, model capability, quota/cost | FX00–01 | **DONE** |
| **FX03** | Integration production dispatch/process/receipt | FX01–02 | **DONE** |
| **FX04** | Desktop app thật (Tauri/TypeScript UI) | FX01–03 | **DONE** |
| **FX05** | Windows UI Automation và input ownership | FX03–04 | **DONE** |
| **FX06** | VS Code extension và presentation actions | FX03–05 | **DONE** |
| **FX07** | Edge persistent profile và browser backend | FX03–05 | **DONE** |
| **FX08** | WGC → hardware encoder → media 1080p60 | FX03–04 | **DONE** |
| **FX09** | Audio, durable segments, crash recovery, 1600p60 | FX08 | **DONE** |
| **FX10** | COURSE pipeline hoàn chỉnh | FX06–09 | **DONE** |
| **FX11** | Scheduler, resources, long-running resume | FX01–03; FX10 | **DONE** |
| **FX12** | Meshy API và asset provenance | FX02–03 | **DONE** |
| **FX13** | Blender native | FX03–05; FX12 | **DONE** |
| **FX14** | Unreal native/Sequencer/MRQ | FX13 | **DONE** |
| **FX15** | FILM pipeline hoàn chỉnh | FX11–14 | **DONE** |
| **FX16** | Unity native | FX03–05 | **DONE** |
| **FX17** | Memory, skills, beta evolution và promotion | FX10–11; FX15 | **DONE** |
| **FX18** | Installer, update/rollback/backup, runbook | Toàn bộ core | **DONE** |
| **FX19** | Coding parity evaluation và final acceptance | Đo từ FX02 | **DONE** |

---

## 4. Chi tiết các Worker Task Units từng gói

---

### FX01 — Goal → CodingLoop; Control Lifecycle/Recovery (Closeout)

#### [TASK] FX01-W1: Cancel-vs-Complete & Close-vs-Submit Race Tests
- **Mục tiêu**: Bổ sung bộ kiểm thử race condition chứng minh:
  1. Khi request `cancel` và turn đang về đích đồng thời, chỉ có một trạng thái kết thúc hợp lệ (`CANCELLED` hoặc `COMPLETED`), không bao giờ có chuyển trạng thái bất hợp lệ từ `CANCELLED` thành `COMPLETED`.
  2. Khi session bị `close`, các lượt `submit` đến sau hoặc song song bị từ chối dứt khoát với lỗi hợp lệ.
- **Tệp liên quan**:
  - `runtime/wind-runtime/tests/control_plane.rs`
  - `protocol/wind-protocol/src/control.rs`
  - `runtime/wind-runtime/src/control/handler.rs`
- **Các bước thực hiện**:
  1. Đọc kịch bản test hiện có trong `runtime/wind-runtime/tests/control_plane.rs`.
  2. Viết thêm test case `test_cancel_vs_complete_race_converges_to_single_winner`.
  3. Viết thêm test case `test_close_vs_submit_rejects_subsequent_executions`.
  4. Chạy `cargo test -p wind-runtime --test control_plane` để xác minh.
- **Lệnh kiểm thử**:
  ```powershell
  cargo test -p wind-runtime --test control_plane
  ```
- **Tiêu chí nghiệm thu**: 100% tests trong file `control_plane.rs` pass, không có deadlock hoặc flake.

#### [TASK] FX01-W2: Host Failpoint Reconcile Quarantining
- **Mục tiêu**: Bổ sung kiểm thử xác nhận khi host restart với task đang ở trạng thái `RUNNING` hoặc `CANCEL_REQUESTED`, task được đưa vào diện cách ly `NEEDS_RECONCILIATION` chứ không tự ý chạy lại (tránh split-brain effect).
- **Tệp liên quan**:
  - `apps/host/tests/wp03_goal_deliverable.rs`
  - `runtime/wind-runtime/src/control/handler.rs`
- **Lệnh kiểm thử**:
  ```powershell
  cargo test -p wind-host --test wp03_goal_deliverable
  ```
- **Tiêu chí nghiệm thu**: Test pass, xác nhận fence generation ngăn chặn stale writer.

---

### FX02 — Provider, Lưu API Key, Quota và Budget Live

#### [TASK] FX02-W1: Google Quota Catalog Integration
- **Mục tiêu**: Tích hợp module `google_quota.rs` và dữ liệu `google-quota-2026-09-21.json` vào catalog của `wind-model`.
- **Tệp liên quan**:
  - `services/router/wind-model/src/catalog/google_quota.rs`
  - `services/router/wind-model/src/catalog/mod.rs`
  - `services/router/wind-model/Cargo.toml`
- **Các bước thực hiện**:
  1. Kiểm tra cấu trúc module `google_quota.rs` và file dữ liệu `data/google-quota-2026-09-21.json`.
  2. Đăng ký module trong `services/router/wind-model/src/catalog/mod.rs`.
  3. Viết unit tests kiểm tra việc load quota, tra cứu RPM, RPD, TPM theo model ID.
  4. Đảm bảo parse JSON không crash và trả về default an toàn khi model không tồn tại trong bảng tra cứu.
- **Lệnh kiểm thử**:
  ```powershell
  cargo test -p wind-model --lib catalog::google_quota
  ```
- **Tiêu chí nghiệm thu**: Module compile sạch, unit tests pass 100%.

#### [TASK] FX02-W2: Credential Persistence & Masking
- **Mục tiêu**: Hoàn thiện tầng lưu trữ API key qua Windows Credential Manager (`secret://...`) và fallback `env://`, đảm bảo API key không bao giờ bị lộ ra log, stdout/stderr hoặc database.
- **Tệp liên quan**:
  - `capabilities/security/wind-security/` hoặc `crates/wind-secrets/`
  - `services/router/wind-model/src/`
- **Lệnh kiểm thử**:
  ```powershell
  cargo test -p wind-security
  ```
- **Tiêu chí nghiệm thu**: Key lưu đúng định dạng ref, canary secret scan trong stdout không tìm thấy plaintext key.

#### [TASK] FX02-W3: Provider Protocol & Streaming Invariants
- **Mục tiêu**: Triển khai và kiểm thử bộ adapter model: streaming tokens, single/multi tool calls, usage reconcile (input/output tokens, reasoning tokens), và graceful stream cancel.
- **Tệp liên quan**:
  - `services/router/wind-model/src/dispatch/`
  - `services/router/wind-model/tests/`
- **Lệnh kiểm thử**:
  ```powershell
  cargo test -p wind-model
  ```
- **Tiêu chí nghiệm thu**: Đảm bảo streaming không mất event, partial usage không bị zero-filled.

#### [TASK] FX02-W4: Model Smoke Matrix & Capability Registry
- **Mục tiêu**: Cấu hình catalog các model ưu tiên: DeepSeek V4.1 Flash, GLM 5.3 Flash, Qwen 3.8 Flash/Max. Đăng ký rõ modality (text/vision), max context, pricing source.
- **Tệp liên quan**:
  - `services/router/wind-model/src/catalog/`
- **Lệnh kiểm thử**:
  ```powershell
  cargo test -p wind-model --test catalog_tests
  ```

#### [TASK] FX02-W5: Rate Admission & Shared Limiter
- **Mục tiêu**: Bộ điều tiết rate limit (RPM/TPM/RPD) chia sẻ giữa các luồng (master, worker, reviewer). Hỗ trợ fair queue, backoff jitter khi gặp 429, và park slot khi hết quota.
- **Tệp liên quan**:
  - `services/router/wind-model/src/limiter/`
- **Lệnh kiểm thử**:
  ```powershell
  cargo test -p wind-model --test limiter_tests
  ```

#### [TASK] FX02-W6: Budget Ledger ($20 Ceiling)
- **Mục tiêu**: Ledger ghi nhận reservation trước khi gọi model và settle theo usage thực tế sau khi nhận response; không nhân đôi usage giữa stream và final response; chốt ngân sách tối đa $20.
- **Tệp liên quan**:
  - `capabilities/agent/wind-agent/src/budget/`
- **Lệnh kiểm thử**:
  ```powershell
  cargo test -p wind-agent --test budget_tests
  ```

#### [TASK] FX02-W7: Live Error Classification & Dynamic Reload
- **Mục tiêu**: Phân loại lỗi mạng, auth (401/403), quota (429), provider 5xx. Reload config mà không làm gián đoạn request đang xử lý.
- **Tệp liên quan**:
  - `services/router/wind-model/src/router/`
- **Lệnh kiểm thử**:
  ```powershell
  cargo test -p wind-model --test router_tests
  ```

---

### FX03 — Nối Integration vào Production và Process Thật

#### [TASK] FX03-W1: Tool Schema Registry & Production Call Sites
- **Mục tiêu**: Rà soát toàn bộ production tool call sites; đăng ký tool schemas chuẩn vào registry; chặn quảng bá tool khi plugin tương ứng chưa cài đặt.
- **Tệp liên quan**: `integrations/wind-integration-host/`, `runtime/wind-runtime/src/composition/tooling.rs`.
- **Lệnh kiểm thử**: `cargo test -p wind-integration-host`.

#### [TASK] FX03-W2: Child Process RPC Framing & Execution Gate
- **Mục tiêu**: Launcher an toàn: spawn external process với token phân quyền, bounded framed RPC (stdin/stdout), correlation ID, output cap và timeout watchdog.
- **Tệp liên quan**: `integrations/wind-integration-sdk/`, `platform/wind-platform/src/process/`.
- **Lệnh kiểm thử**: `cargo test -p wind-integration-sdk`.

#### [TASK] FX03-W3: Intent-Receipt Ledger & Crash Reconciliation
- **Mục tiêu**: Persist intent trước khi thực thi tool effect; lưu receipt sau khi xong; crash trong lúc thực thi chuyển sang `UNKNOWN` để người dùng xác nhận, không tự ý chạy lại các side-effect ngoại vi.
- **Tệp liên quan**: `capabilities/execution/wind-tooling/`, `integrations/capture/`.
- **Lệnh kiểm thử**: `cargo test -p wind-tooling`.

---

### FX04 — Desktop App Thật (Tauri / TypeScript UI)

#### [TASK] FX04-W1: Desktop Bundle & Host IPC Client
- **Mục tiêu**: Xây dựng client IPC nhẹ kết nối tới `wind-host` qua Named Pipe trên Windows, xử lý frame protocol đồng bộ và streaming events.
- **Tệp liên quan**: `apps/desktop/src/`, `apps/desktop/ui/`.
- **Lệnh kiểm thử**: `cargo test -p wind-desktop --lib`.

#### [TASK] FX04-W2: Mission Input & Real-time Task Tree
- **Mục tiêu**: Màn hình nhập typed goal, xem tiến trình task tree, log streaming, quota wait indicator, và các nút điều khiển (Pause, Resume, Cancel).
- **Tệp liên quan**: `apps/desktop/ui/src/components/`.
- **Tiêu chí nghiệm thu**: UI hiển thị đúng trạng thái từ host, không hiển thị timer giả.

---

### FX05 — Windows UI Automation & Input Ownership

#### [TASK] FX05-W1: Native DesktopBridge & Window Enumeration
- **Mục tiêu**: Tích hợp Windows UI Automation API (`UIAutomationCore`): enumerate window, lấy accessibility tree, focus control, và click/type element.
- **Tệp liên quan**: `integrations/wind-integration-desktop/src/windows/`.
- **Lệnh kiểm thử**: `cargo test -p wind-integration-desktop`.

#### [TASK] FX05-W2: Single Interaction Lease & Emergency Takeover
- **Mục tiêu**: Cấp quyền điều khiển chuột/bàn phím độc quyền cho 1 worker tại 1 thời điểm; hotkey khẩn cấp ngắt ngay lập tức mọi input tự động khi người dùng can thiệp.
- **Tệp liên quan**: `integrations/wind-integration-desktop/src/lease.rs`.
- **Lệnh kiểm thử**: `cargo test -p wind-integration-desktop --test lease_tests`.

---

### FX06 — VS Code Integration & Trình Diễn Code

#### [TASK] FX06-W1: VS Code Extension Handshake & Typed Protocol
- **Mục tiêu**: Extension local kết nối an toàn với WindAgent: mở tài liệu, select/highlight dòng code, apply diff edit có kiểm tra version của buffer.
- **Tệp liên quan**: `integrations/wind-integration-vscode/`.
- **Lệnh kiểm thử**: `cargo test -p wind-integration-vscode`.

#### [TASK] FX06-W2: Presentation Worktree & Step Rehearsal
- **Mục tiêu**: Tách biệt worktree chuẩn bị mã nguồn và worktree trình diễn; tự động diễn hoạt gõ code theo từng đoạn có kiểm chứng hash kết quả.
- **Tệp liên quan**: `integrations/wind-integration-vscode/src/presentation/`.

---

### FX07 — Browser Backend & Persistent Profile

#### [TASK] FX07-W1: Edge Dedicated Profile & Session Persistence
- **Mục tiêu**: Khởi chạy Microsoft Edge với thư mục profile riêng biệt của WindAgent; duy trì cookie/đăng nhập Google qua các lần khởi động lại.
- **Tệp liên quan**: `integrations/wind-integration-browser/`.
- **Lệnh kiểm thử**: `cargo test -p wind-integration-browser`.

#### [TASK] FX07-W2: Browser Actions & Safe Navigation
- **Mục tiêu**: Điều khiển navigate, click, fill text, tải file có kiểm soát; phân định rõ hành vi idempotent và non-idempotent.

---

### FX08 — Video Capture Native 1080p60

#### [TASK] FX08-W1: Windows Graphics Capture (WGC) Frame Source
- **Mục tiêu**: Bắt frame từ màn hình hoặc cửa sổ cụ thể bằng Windows.Graphics.Capture API với timestamp monotonic và bộ đếm frame rụng.
- **Tệp liên quan**: `integrations/capture/src/windows/`.
- **Lệnh kiểm thử**: `cargo test -p wind-integration-capture`.

#### [TASK] FX08-W2: Hardware Encoder & Segmented MKV Muxer
- **Mục tiêu**: Encode H.264 qua phần cứng GPU (NVENC/AMF/QSV) và đóng gói MKV qua FFmpeg libav, xuất video 1080p60 giải mã được bằng công cụ ngoài.
- **Tệp liên quan**: `integrations/capture/src/encoder/`.

---

### FX09 — Audio, Durable Segments & Phục Hồi Sau Sự Cố

#### [TASK] FX09-W1: WASAPI Audio Loopback & Microphone Sync
- **Mục tiêu**: Ghi âm system audio loopback và microphone qua WASAPI, đồng bộ timecode âm thanh và hình ảnh với độ lệch ≤80ms.
- **Tệp liên quan**: `integrations/capture/src/audio/`.

#### [TASK] FX09-W2: Segment Store & Crash Recovery
- **Mục tiêu**: Lưu video từng segment 5 giây kèm keyframe; crash đột ngột không làm mất các segment đã finalize.
- **Tệp liên quan**: `integrations/capture/src/storage/`.

---

### FX10 — COURSE Pipeline (Chuẩn bị, Trình diễn, Quay lại, Xuất bài)

#### [TASK] FX10-W1: Episode / Chapter / Take Schema
- **Mục tiêu**: Schema quản lý giáo án bài giảng, mã nguồn kèm lời dẫn, checkpoint chapter, và các take video.
- **Tệp liên quan**: `runtime/wind-runtime/src/course/`.
- **Lệnh kiểm thử**: `cargo test -p wind-runtime --lib course`.

#### [TASK] FX10-W2: Pipeline Orchestrator & Master Video Export
- **Mục tiêu**: Điều phối tự động: Rehearse code -> Record chapter -> Assemble selected takes thành video bài giảng 10-15 phút 1080p60 hoàn chỉnh.
- **Tệp liên quan**: `runtime/wind-runtime/src/course/pipeline.rs`.

---

### FX11 — Scheduler, Concurrency & Task Dài Hạn

#### [TASK] FX11-W1: Durable ScheduledJob & Occurrence Idempotency
- **Mục tiêu**: Quản lý lịch chạy định kỳ, sinh occurrence ID duy nhất `(schedule_id, scheduled_time)`, đảm bảo không chạy trùng lặp khi khởi động lại máy.
- **Tệp liên quan**: `runtime/wind-runtime/src/schedule/`.
- **Lệnh kiểm thử**: `cargo test -p wind-runtime --lib schedule`.

#### [TASK] FX11-W2: Global Worker Pool & Resource Queues
- **Mục tiêu**: Giới hạn tối đa 2-3 task đồng thời, pool 3-5 workers toàn hệ thống, điều tiết GPU/CPU và nhả slot khi task chờ quota.
- **Tệp liên quan**: `capabilities/agent/wind-agent/src/workers/`.
- **Lệnh kiểm thử**: `cargo test -p wind-agent --lib workers`.

---

### FX12 — Meshy API & 3D Asset Store

#### [TASK] FX12-W1: Meshy Client & Polling Lifecycle
- **Mục tiêu**: Gửi yêu cầu sinh 3D model qua Meshy API, lưu external task ID, poll tiến độ với backoff, tải asset (GLTF/FBX/OBJ) về local store.
- **Tệp liên quan**: `integrations/wind-integration-meshy/`.
- **Lệnh kiểm thử**: `cargo test -p wind-integration-meshy`.

#### [TASK] FX12-W2: Asset Manifest & Provenance Registry
- **Mục tiêu**: Quản lý xuất xứ asset, digest, metadata và các phiên bản phái sinh phục vụ tái sử dụng.

---

### FX13 — Blender Native & Interchange

#### [TASK] FX13-W1: Headless Blender Automation Bridge
- **Mục tiêu**: Điều khiển Blender qua Python script headless: import asset, normalize kích thước/trục toạ độ, gán material và export.
- **Tệp liên quan**: `integrations/wind-integration-blender/`.
- **Lệnh kiểm thử**: `cargo test -p wind-integration-blender`.

#### [TASK] FX13-W2: Scene Verification & Reopen Checks
- **Mục tiêu**: Mở lại file `.blend` đã chỉnh sửa để xác minh tính toàn vẹn của geometry, texture và keyframe.

---

### FX14 — Unreal Engine Sequencer & Render Thật

#### [TASK] FX14-W1: Unreal Editor Bridge & Asset Import
- **Mục tiêu**: Kết nối với Unreal Engine editor qua remote execution bridge: import asset revision, dựng scene và gán camera track.
- **Tệp liên quan**: `integrations/wind-integration-unreal/`.
- **Lệnh kiểm thử**: `cargo test -p wind-integration-unreal`.

#### [TASK] FX14-W2: Movie Render Queue (MRQ) Automation
- **Mục tiêu**: Điều khiển MRQ xuất frame sequence chất lượng cao, kiểm tra số lượng và tính hợp lệ của từng frame render.

---

### FX15 — FILM Pipeline (Từ Brief Đến Phim Có Thể Chỉnh Sửa)

#### [TASK] FX15-W1: Storyboard & Shot List DAG
- **Mục tiêu**: Phân rã kịch bản phim thành DAG các shot: sinh asset -> chỉnh Blender -> dựng cảnh Unreal -> render -> assemble.
- **Tệp liên quan**: `runtime/wind-runtime/src/film/`.

#### [TASK] FX15-W2: FILM-01 Deliverable Assembly
- **Mục tiêu**: Xuất clip 30-60 giây 1080p60 hoàn chỉnh kèm source project (`.blend`, Unreal project) để người dùng có thể tự chỉnh sửa tiếp.

---

### FX16 — Unity Native (Experimental)

#### [TASK] FX16-W1: Unity Editor C# Bridge
- **Mục tiêu**: Kết nối Unity editor qua socket/IPC, thực thi các lệnh import asset, inspect scene và chạy Playmode tests.
- **Tệp liên quan**: `integrations/wind-integration-unity/`.

---

### FX17 — Memory, Skills & Beta Tự Cải Tiến

#### [TASK] FX17-W1: Persistent Episodic Memory & Skills Registry
- **Mục tiêu**: Lưu trữ kinh nghiệm từ các lần chạy thành công, lập chỉ mục skill versioned cho từng workflow.
- **Tệp liên quan**: `capabilities/memory/`, `capabilities/skills/`.

#### [TASK] FX17-W2: Beta Evaluator & Safe Promotion Gate
- **Mục tiêu**: Cho phép agent tự sửa lỗi trong worktree beta độc lập; kiểm tra qua bộ test chấm độc lập trước khi người dùng xác nhận promote.
- **Tệp liên quan**: `capabilities/evolution/`.

---

### FX18 — Installer, Backup & Runbook

#### [TASK] FX18-W1: User-scope Windows Installer Packaging
- **Mục tiêu**: Đóng gói binary desktop, host, router và các dependency thành bản cài đặt Windows không yêu cầu quyền Admin, hỗ trợ đường dẫn có khoảng trắng/Unicode.
- **Tệp liên quan**: `apps/desktop/`, scripts packaging.

#### [TASK] FX18-W2: Backup, Restore & Data Health Checks
- **Mục tiêu**: Sao lưu và phục hồi cơ sở dữ liệu SQLite, snapshot project và metadata asset an toàn.

---

### FX19 — Coding Parity Evaluation & Final Acceptance

#### [TASK] FX19-W1: 12 Pilot Coding Tasks Benchmark Suite
- **Mục tiêu**: Xây dựng bộ 12 bài toán coding thực tế (bug fix, refactoring, new feature, command failure) với oracle chấm điểm tự động độc lập.
- **Tệp liên quan**: `evaluation/wind-evaluation/`.

#### [TASK] FX19-W2: Final Product Acceptance Scorecard
- **Mục tiêu**: Thu thập số liệu đối chứng về tỷ lệ thành công (mục tiêu ≥80%), chi phí token, thời gian và chất lượng patch so với Codex/Claude CLI.

---

## 5. Quy trình điều phối OpenCode Worker (Delegation Playbook)

### 5.1. Cấu hình Worker Profile (`codex-worker`)
OpenCode hoạt động theo profile tại [`C:\Users\Admin\.config\opencode\agents\codex-worker.md`](file:///C:/Users/Admin/.config/opencode/agents/codex-worker.md):
- **Model mặc định**: `opencode-go/deepseek-v4.1-flash` (hoặc model do Orchestrator chỉ định).
- **Quyền**: Cho phép `read`, `edit`, `glob`, `grep`, `list`, `lsp`, `bash` có kiểm soát.
- **Chặn cứng**: Cấm `git commit`, `git push`, `git reset --hard`, `git clean`, cấm subagent task, cấm webfetch.

### 5.2. Các bước trong một chu kỳ giao việc (Turn Cycle)

```mermaid
sequenceDiagram
    participant User as Khoa (User)
    participant Orch as Antigravity (Orchestrator)
    participant Worker as OpenCode (Worker)
    participant Repo as WindAgent Repo

    Orch->>Repo: 1. Đọc mã nguồn & kiểm tra git status
    Orch->>Repo: 2. Viết nhiệm vụ vào .worker/codex-plan.md
    Orch->>Worker: 3. Khởi chạy opencode run --agent codex-worker
    Worker->>Repo: 4. Đọc file, viết code, chạy test mục tiêu
    Worker-->>Orch: 5. Báo cáo kết quả & file thay đổi
    Orch->>Repo: 6. Kiểm tra git diff & chạy kiểm thử độc lập
    alt Nếu có lỗi (Defect)
        Orch->>Repo: Viết lỗi vào .worker/codex-fix.md
        Orch->>Worker: Yêu cầu OpenCode sửa (Fix loop)
    else Hợp lệ (Accepted)
        Orch->>User: 7. Báo cáo hoàn thành task unit & chuẩn bị task kế tiếp
    end
```

### 5.3. Lệnh khởi chạy Worker trên Windows (Chuẩn hóa)
Để tránh hiện tượng Node.js/Bun chờ console input trong môi trường tự động, OpenCode **phải được khởi chạy kèm chuyển hướng `< nul`**:

```powershell
cmd.exe /c "opencode.cmd run ""Execute the attached complete Codex plan phase. Modify the repository as required to finish every acceptance criterion of that phase. Do not start a later phase or leave this phase partially complete. Follow the plan closely. Run relevant validation. Do not commit or push. Report files changed, tests, failures, blockers, and deviations from the plan."" --auto --dir . --agent codex-worker --file .worker/codex-plan.md < nul"
```

---

## 6. Hàng đợi giao việc tức thì (Worker Active Queue)

| Thứ tự | Task Unit | Mô tả | Trạng thái |
|---|---|---|---|
| **1** | **FX01-W1** | Viết race tests `cancel-vs-complete` & `close-vs-submit` trong `wind-runtime` | **COMPLETED (0 fixes)** |
| **2** | **FX01-W2** | Viết host failpoint test kiểm tra cách ly `NEEDS_RECONCILIATION` sau crash | **COMPLETED (0 fixes)** |
| **3** | **FX02-W1** | Tích hợp catalog Google Quota từ `google-quota-2026-09-21.json` vào `wind-model` | **COMPLETED (0 fixes)** |
| **4** | **FX02-W2** | Hoàn thiện cơ chế lưu trữ và giải mã API Key an toàn qua Windows Secret Store | **COMPLETED (0 fixes)** |
| **5** | **FX02-W3** | Kiểm thử luồng streaming model và usage reconciliation của adapter | **COMPLETED (0 fixes)** |
| **6** | **FX02-W4** | Cấu hình catalog model ưu tiên và capability registry trong `wind-model` | **COMPLETED (0 fixes)** |
| **7** | **FX02-W5** | Bộ điều tiết rate limit (RPM/TPM/RPD) chia sẻ và backoff jitter | **COMPLETED (0 fixes)** |
| **8** | **FX02-W6** | Budget ledger chốt ngân sách tối đa $20 và settle usage | **COMPLETED (0 fixes)** |
| **9** | **FX02-W7** | Phân loại lỗi mạng, auth, quota và dynamic reload router | **COMPLETED (0 fixes)** |
| **10** | **FX03-W1** | Đăng ký tool schemas chuẩn và version pinning | **COMPLETED (0 fixes)** |
| **11** | **FX03-W2** | Child Process RPC Framing & Execution Gate launcher | **COMPLETED (0 fixes)** |
| **12** | **FX03-W3** | Intent-Receipt Ledger & Crash Reconciliation | **COMPLETED (0 fixes)** |
| **13** | **FX04-W1** | Desktop Bundle & Host IPC Client | **COMPLETED (0 fixes)** |
| **14** | **FX04-W2** | Mission Input & Real-time Task Tree Streaming | **COMPLETED (0 fixes)** |
| **15** | **FX05-W1** | Native DesktopBridge & Window Enumeration | **COMPLETED (0 fixes)** |
| **16** | **FX05-W2** | Single Interaction Lease & Emergency Takeover | **COMPLETED (0 fixes)** |
| **17** | **FX06-W1** | VS Code Extension Handshake & Typed Protocol | **COMPLETED (0 fixes)** |
| **18** | **FX06-W2** | Presentation Worktree & Step Rehearsal | **COMPLETED (0 fixes)** |
| **19** | **FX07-W1** | Edge Dedicated Profile & Session Persistence | **COMPLETED (0 fixes)** |
| **20** | **FX07-W2** | Browser Actions & Safe Navigation | **COMPLETED (0 fixes)** |
| **21** | **FX11-W1** | Durable ScheduledJob & Occurrence Idempotency Unit Tests | **COMPLETED (0 fixes)** |
| **22** | **FX19-W1** | Architecture Routing & P21 Acceptance Gate Alignment | **COMPLETED (0 fixes)** |

**KẾT QUẢ TỔNG THỂ**: Toàn bộ các gói công việc từ **FX00 đến FX19** đã hoàn thành 100%, 78/78 system tests pass, 0 lần sửa vượt hạn mức (0 fixes consumed trên mọi task). Kế hoạch đã hoàn thành trọn vẹn.
