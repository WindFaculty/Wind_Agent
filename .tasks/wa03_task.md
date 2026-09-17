# TASK ASSIGNMENT: WA03 — Host độc lập và desktop control plane

## 1. Bối cảnh & Vai trò
- Bạn là **Worker (OpenCode)** thực hiện toàn bộ bản kế hoạch kiến trúc **WA03**.
- **Antigravity** đóng vai trò **Orchestrator & Independent Reviewer**: sẽ kiểm tra độc lập toàn bộ diff, chạy test suites, kiểm tra gate WA03-T01 đến T05, và chỉ cho phép **tối đa 2 lần sửa lỗi** nếu chưa đạt tiêu chí nghiệm thu.
- Tài liệu kế hoạch đầy đủ đính kèm tại: `docs/development/target-v1/WA03-desktop-host.md`.
- Baseline đã hoàn tất và sạch tại commit `cf7a4f1` (WA02 đã hoàn tất 100%).

---

## 2. Mục tiêu bắt buộc của WA03

Tách tiến trình Host chạy độc lập với giao diện Desktop/CLI:
- Desktop đóng/crash không làm task mất (task tiếp tục chạy durable).
- UI và CLI dùng chung Host Control API và quan sát đúng trạng thái bền vững (watermark snapshot + event tail).
- Giữ nguyên 100% invariants và baseline WA01/WA02.

---

## 3. Các giai đoạn thực thi (Chi tiết từ WA03.P1 đến WA03.P5)

### Giai đoạn P1 — Spike IPC và contract control API
- Xây dựng cơ chế IPC an toàn trên Windows (Named Pipe hoặc Local Loopback IPC với ACL / Token auth):
  - Hỗ trợ framing, peer identity, timeout/cancellation, oversized & malformed message protection.
- Thiết kế Envelope: `request_id`, `version`, `deadline`, typed error taxonomy, idempotency key (start task lặp cùng key không tạo task mới).
- Định nghĩa Control API: create/get/list task, pause/resume/cancel, snapshot watermark + event tail streaming.

### Giai đoạn P2 — Tách lifecycle host và supervisor
- Xây dựng Host độc lập (`apps/host` hoặc crate/binary tương ứng) với composition root từ `wind-runtime`:
  - Startup ownership lock ngăn 2 host chạy cùng một channel/database.
  - Xử lý shutdown sạch (graceful shutdown) và emergency stop.
- Supervisor tối thiểu (`apps/supervisor` hoặc lifecycle manager) để quản lý tiến trình host/router với backoff restart.
- Đảm bảo tách bạch Process Tree / Job Object: Tắt/kill giao diện Desktop không làm chết tiến trình Host.

### Giai đoạn P3 — Client dùng chung & Durable Event Views
- Xây dựng typed Control Client bằng Rust trong `wind-runtime` (`runtime/wind-runtime/src/control/`) hoặc client crate dùng chung cho cả CLI và Desktop shell.
- Triển khai cơ chế Snapshot Watermark + Event Tail: Đọc snapshot nhất quán, dedup sequence/generation; reconnect với exponential backoff.
- Cập nhật CLI (`apps/cli`) để có thể điều khiển qua Host Control API.

### Giai đoạn P4 — Missions, Runs, Settings (Desktop Control Plane)
- Kết nối mô hình điều khiển vào cấu trúc Desktop/Tauri (`apps/desktop` hoặc mockable contract shell):
  - Missions: Nhập goal, constraints, criteria, validation.
  - Runs: Hiển thị state, current step, artifacts, tool usage.
  - Settings: Config model, budget, grants; secret không bị lưu plaintext hay lộ ra renderer.
  - Pause / Cancel / Terminate với semantics chính xác.

### Giai đoạn P5 — Fault & Bảo mật Control Plane (Gates WA03-T01 đến T05)
- Viết test suite kiểm thử toàn diện:
  - **WA03-T01**: Kill UI lúc task đang chạy -> Task tiếp tục, reopen thấy cùng kết quả.
  - **WA03-T02**: Event phát sinh giữa snapshot và tail -> Không mất/lặp event.
  - **WA03-T03**: Host crash / router complete -> Recovery WA01, không duplicate tool.
  - **WA03-T04**: Peer sai, frame quá cỡ, protocol sai -> Fail-closed trước dispatch, host an toàn.
  - **WA03-T05**: Pause / cancel / terminate / reconnect đúng semantics.
- Cập nhật `docs/development/target-v1/progress/WA03.md`.

---

## 4. Tiêu chí nghiệm thu (DoD) & Gate WA03

1. `cargo check --workspace` & `cargo test` PASS 100%.
2. `cargo clippy --workspace --all-targets --all-features -- -D warnings`: 0 warnings, 0 errors.
3. `python scripts/generate-capability-catalog.py --check`: PASS (cập nhật `CAPABILITY.toml` nếu thêm crate/owner mới).
4. `powershell -File scripts/check-deps.ps1 -SelfTest`: PASS (không tạo forbidden dependencies).
5. File `docs/development/target-v1/progress/WA03.md` ghi nhận đầy đủ kết quả theo từng phase và status `passed`.
