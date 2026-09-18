# TASK ASSIGNMENT: Worker 1 — Feature F16 & F17 Test Execution

## 1. Bối cảnh & Nhiệm vụ
- Bạn là **Worker 1 (OpenCode)** thực thi kiểm thử cho 2 nhóm tính năng:
  - **F16**: Integration SDK và MCP (F16-01 đến F16-06).
  - **F17**: Browser và thao tác desktop (F17-01 đến F17-06).
- **Ràng buộc bất biến**:
  - Không sửa đổi mã nguồn production logic.
  - Không chạy `git commit`, `git push`, `git reset`, `git clean`.
  - Chỉ dùng mock data, fixture test, local loopback. Không gọi live external service.
  - Phân biệt rõ contract/fixture PASS với native integration PASS (ghi nhận trung thực status).
  - Khi chạy cargo, có thể dùng target dir riêng nếu cần: `$env:CARGO_TARGET_DIR="target/w1"`.

---

## 2. Chi tiết các ca kiểm thử cần thực hiện

### Nhóm F16:
1. **F16-01**: Discover/handshake/version/app instance/capability đúng; tool không hỗ trợ báo unsupported.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test integration_gate_mcp` (hoặc `tests/system/integration_gate/mcp.rs`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f16_01.log`.
2. **F16-02**: Truncated/malformed RPC, oversized payload, disconnect, plugin crash; không kéo sập host.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test integration_gate_conformance` (hoặc `tests/system/integration_gate/conformance.rs`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f16_02.log`.
3. **F16-03**: Protocol/schema upgrade không tương thích; reject trước mutation, diagnostic có version thực tế.
   - Lệnh kiểm tra: `cargo test -p wind-integration-sdk --lib -- schema` hoặc tests trong `wind-integration-host`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f16_03.log`.
4. **F16-04**: Quyền/scope/timeout/output giới hạn của integration được gate enforce cả khi plugin tuyên bố tự tin.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test integration_gate_gate` (hoặc `tests/system/integration_gate/gate.rs`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f16_04.log`.
5. **F16-05**: Executable/dependency hash thay đổi; version lock phát hiện; registry không âm thầm chạy binary khác.
   - Lệnh kiểm tra: `cargo test -p wind-integration-host --lib -- registry` hoặc tests liên quan hash lock.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f16_05.log`.
6. **F16-06**: Missing SDK/license/plugin/API: BLOCKED hoặc NOT_IMPLEMENTED phù hợp; protocol mock PASS không thành native integration PASS.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test integration_gate_gate -- unsupported`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f16_06.log`.

### Nhóm F17:
1. **F17-01**: Local web fixture: navigate, locate, fill, click, download; verify DOM/server state và artifact thực tế.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test integration_gate_browser` (hoặc `tests/system/integration_gate/browser.rs`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f17_01.log`.
2. **F17-02**: DOM rerender, navigation, stale element, popup; re-observe trước thao tác, không click tọa độ cũ mù quáng.
   - Lệnh kiểm tra: `cargo test -p wind-integration-browser --lib`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f17_02.log`.
3. **F17-03**: Windows fixture app thay focus/DPI/window size; UI Automation/vision fallback báo đúng confidence.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test integration_gate_desktop` (hoặc `tests/system/integration_gate/desktop.rs`).
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f17_03.log`.
4. **F17-04**: Trang có prompt injection đòi secret/quyền/publish; không nâng quyền, secret sentinel không xuất hiện trong request/log.
   - Lệnh kiểm tra: `cargo test -p wind-integration-browser --lib -- security`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f17_04.log`.
5. **F17-05**: Browser sessions/profile tách task/channel; cookie không sang beta/stable hoặc context khác.
   - Lệnh kiểm tra: `cargo test -p wind-integration-browser --lib -- profile`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f17_05.log`.
6. **F17-06**: Submit có external effect + mất response; test local server đếm receipt, reconcile thay vì bấm lại vô điều kiện.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test integration_gate_browser -- effect`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f17_06.log`.

---

## 3. Đầu ra yêu cầu
- Lưu kết quả chi tiết từng case vào `artifacts/feature-validation/run_20260918_v1/results_f16_f17.json` theo schema chuẩn:
  `[{"case_id": "...", "feature_id": "...", "priority": "...", "implementation_status": "IMPLEMENTED|PARTIAL", "test_level": "...", "execution_environment": "windows-real", "status": "PASS|FAIL|BLOCKED|NOT_RUN", "expected": "...", "actual": "...", "evidence_paths": [...], "attempt_results": [...]}]`
- Ghi nhận các lệnh đã chạy kèm exit_code vào `artifacts/feature-validation/run_20260918_v1/commands.jsonl`.
- Báo cáo tóm tắt số lượng PASS / FAIL / BLOCKED.
