# TASK SPECIFICATION: WP03 — Từ goal đến deliverable thật (M1)

## 1. Thông tin nhiệm vụ
- **Task ID**: WP03-GOAL-TO-DELIVERABLE-M1
- **Baseline Commit**: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- **Target Repo**: Local repo tại `d:\code_ca_nhan\WindAgent`
- **Tài liệu nguồn**: `WindAgent_Product_Plan_eea879a_v1.md` (§8 WP03, §10 AC01-AC07) và `product-audit-eea879a-20260920/FINDINGS.md` (FND-01, FND-02, FND-03, FND-04, FND-06).

## 2. Mục tiêu
Nối thông toàn diện luồng thực thi: **Goal Text -> Control Handler -> AgentFacade / CodingLoop -> Tool Execution -> Verification -> Verified Artifact / Patch**. Khắc phục triệt để các phát hiện trọng yếu FND-01, FND-02, FND-03, FND-04, FND-06 để đạt Milestone M1 (Coding Desktop nền tảng).

## 3. Ràng buộc quan trọng (Strict Constraints)
1. **Không sửa/xóa các file tài liệu người dùng**.
2. **Tuân thủ giới hạn kiến trúc**: Các file code production không vượt quá 1000 LOC (`cargo test -p wind-architecture-tests --test file_size`).
3. **Không tạo false-success**: Không dùng mock trả về PASS mà phải thực hiện logic điều phối, verification và process lifecycle thực tế.
4. Chạy `cargo check --workspace` và `cargo test` sạch trước khi bàn giao.

## 4. Các yêu cầu kỹ thuật chi tiết

### Yêu cầu 1: Typed Goal Submission & CodingLoop Execution (FND-02, AC01)
- Hiện tại: `handler.rs:117 task_create` bỏ qua trường `goal`; `ControlMethod` không có phương thức thực thi turn coding; `CodingLoop` chỉ được gọi từ CLI (`chat.rs`).
- Giải pháp:
  - Bổ sung hoặc hoàn thiện xử lý `goal` trong control protocol (`protocol/wind-protocol/src/control.rs`) và handler (`runtime/wind-runtime/src/control/handler.rs`):
    - Khi nhận `task_create` có `goal` (hoặc method `task_execute`/`turn_execute`), handler lưu trữ và kích hoạt thực thi qua `AgentFacade::coding_task` hoặc engine thực thi task tương ứng.
    - Trả về thông tin trạng thái tiến trình, deliverable (patch/diff) và kết quả xác minh từ `VerificationRunner`.
    - Negative case: Goal rỗng hoặc sai cú pháp bị từ chối với lỗi rõ ràng.

### Yêu cầu 2: Bounded Multi-Client Concurrent Servicing trên Host (FND-03, AC03)
- Hiện tại: `apps/host/src/lib.rs:104` vòng `accept` gọi `serve_connection` đồng bộ, khiến client A giữ kết nối thì client B (health/cancel) bị treo không được accept.
- Giải pháp:
  - Chuyển `serve_connection` sang xử lý đa luồng có giới hạn (bounded concurrent servicing, ví dụ thread pool hoặc `std::thread::spawn` có semaphore giới hạn số client đồng thời, mặc định 8-16 clients).
  - Client B có thể kết nối gửi lệnh `Health`, `TaskCancel`, `TaskGet` trong khi client A đang duy trì kết nối hoặc tác vụ dài đang chạy.

### Yêu cầu 3: Durable Idempotency kèm Request Digest (FND-04, AC02)
- Hiện tại: `handler.rs:57` `cache_key = format!("{}|{}", method, idempotency_key)` không có payload digest và chỉ lưu memory.
- Giải pháp:
  - Cache key phải kết hợp: `method`, `idempotency_key`, và `payload_digest` (sha256 hex của canonical payload).
  - Cùng `idempotency_key` nhưng payload khác nhau -> Trả về lỗi `Conflict` (AC02), không được trả về kết quả cũ.
  - Phục hồi hoặc đồng bộ với durable store của session để tồn tại qua restart.

### Yêu cầu 4: Concrete Plugin Launcher & Lifecycle (FND-06, AC07)
- Hiện tại: `integrations/wind-integration-host/src/plugin.rs:220 ensure_running` chỉ đổi enum trạng thái sang `Running` mà không spawn OS process thật.
- Giải pháp:
  - Bổ sung cấu trúc `PluginProcessLauncher` hỗ trợ spawn process thật (`std::process::Command`), kiểm tra PID, handshake trao đổi phiên bản/capability ban đầu, phát hiện crash/liveness và cleanup process con khi dừng/hủy.
  - Kiểm tra binary hash/version trước khi spawn; từ chối binary bị mismatch (AC07).

### Yêu cầu 5: Bộ Test Hệ thống WP03 (`tests/system/wp03_goal_deliverable.rs`)
Viết bộ test hệ thống kiểm chứng:
1. `test_ac01_typed_goal_submission_executes_coding_task`: Client gửi goal text -> nhận session, trigger coding turn, tạo patch sandbox có verifier.
2. `test_ac02_same_idempotency_key_different_payload_conflicts`: Cùng key khác payload bị Conflict.
3. `test_ac03_multi_client_concurrent_health_and_cancel`: Client A giữ kết nối, Client B đồng thời kết nối gọi health/cancel thành công mà không bị chặn.
4. `test_ac07_plugin_launcher_spawn_and_hash_verification`: Thử nghiệm launcher với executable giả định; hash sai bị từ chối; process thật được theo dõi PID và dọn dẹp khi stop.
5. `test_fair_worker_and_resource_queue`: Kiểm tra hàng đợi phân bổ tài nguyên hợp lý cho tác vụ.

## 5. Đầu ra bàn giao (Deliverables)
1. Các file mã nguồn sửa đổi trong `runtime/wind-runtime`, `apps/host`, `protocol/wind-protocol`, `integrations/wind-integration-host`.
2. File test hệ thống `tests/system/wp03_goal_deliverable.rs` đạt 100% pass.
3. Báo cáo Handover `.tasks/wp03_handover.md`.
