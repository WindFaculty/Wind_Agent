# TASK ASSIGNMENT: WA05 — Integration SDK, browser và desktop

## 1. Bối cảnh & Vai trò
- Bạn là **Worker (OpenCode)** thực hiện toàn bộ bản kế hoạch kiến trúc **WA05**.
- **Antigravity** đóng vai trò **Orchestrator & Independent Reviewer**: sẽ kiểm tra độc lập toàn bộ diff, chạy test suites, kiểm tra gate WA05-T01 đến T06, và chỉ cho phép **tối đa 2 lần sửa lỗi** nếu chưa đạt tiêu chí nghiệm thu.
- Tài liệu kế hoạch đầy đủ đính kèm tại: `docs/development/target-v1/WA05-integration-sdk.md`.
- Baseline đã hoàn tất và sạch tại commit `e362109` (WA04 đã hoàn tất 100%).

---

## 2. Mục tiêu bắt buộc của WA05

Mọi app tool, MCP, script và skill đều phải gọi qua một execution gate duy nhất:
- Thêm domain integration mới mà không cần sửa orchestrator core.
- Hai vertical slices thực tế: Browser (thao tác web fixture) và Windows Desktop (thao tác ứng dụng desktop fixture).
- Giữ nguyên 100% invariants và baseline WA01/WA02/WA03/WA04.

---

## 3. Các giai đoạn thực thi (Chi tiết từ WA05.P1 đến WA05.P5)

### Giai đoạn P1 — Tool/handshake contract
- Xây dựng `integrations/sdk/`: `ToolDefinition` (schemas, effect class, timeout, idempotency, verification, permissions), `Receipt` (operation/attempt ID, external ID, artifacts, status).
- Triển khai cơ chế Handshake (phiên bản protocol, supported operations, health check) và Catalog discovery.

### Giai đoạn P2 — Gate duy nhất và Process Isolation
- Hoàn thiện pipeline: validate -> persist -> resolve identity -> authorize -> lease -> revalidate -> PREPARED/DISPATCHING -> invoke -> receipt -> verify -> evidence.
- Xây dựng `integrations/host/`: Process isolation qua framed RPC/stdio hoặc named pipe, lazy start theo capability, chặn gọi trực tiếp từ renderer/planner.
- Effect-class replay matrix: read-only, idempotent write, reversible write, non-reversible unknown reconcile.

### Giai đoạn P3 — Browser Vertical Slice
- Triển khai `integrations/browser/`: Discovery/attach, tools navigate/observe/interact/download.
- Observation mang URL, DOM/accessibility snapshot, selector scoped frame identity.
- Bảo vệ chống prompt injection từ page text, không rò rỉ cookie/secret. Reconcile submit khi mất kết nối.

### Giai đoạn P4 — Windows Desktop Vertical Slice
- Triển khai `integrations/desktop/`: UI Automation / accessibility bridge, focus/window identity check trước effect, visual coordinate fallback có bounds/DPI check.
- Interaction lease đơn nhất cho desktop; xử lý app treo/đóng/UAC fail-closed.

### Giai đoạn P5 — Discovery UI và SDK Conformance (Gates WA05-T01 đến T06)
- Tích hợp Integrations view trong `apps/desktop/src/features/integrations/`: trạng thái health, supported, permissions.
- Bộ Conformance Test Harness kiểm thử:
  - **WA05-T01**: Thiếu grant -> Gate deny, không side effect.
  - **WA05-T02**: Plugin crash/timeout/version mismatch -> Host an toàn, typed failure.
  - **WA05-T03**: Submit rồi disconnect -> Reconcile receipt, không duplicate submit.
  - **WA05-T04**: Focus/DPI/layout thay đổi -> Reobserve hoặc abort, không click tọa độ cũ.
  - **WA05-T05**: Page prompt injection -> Grant/policy không đổi, secrets an toàn.
  - **WA05-T06**: Hai worker đòi desktop -> Interaction lease fencing tuần tự hóa.
- Cập nhật `docs/development/target-v1/progress/WA05.md`.

---

## 4. Tiêu chí nghiệm thu (DoD) & Gate WA05

1. `cargo check --workspace` & `cargo test` PASS 100%.
2. `cargo clippy --workspace --all-targets --all-features -- -D warnings`: 0 warnings, 0 errors.
3. `python scripts/generate-capability-catalog.py --check`: PASS.
4. `powershell -File scripts/check-deps.ps1 -SelfTest`: PASS.
5. File `docs/development/target-v1/progress/WA05.md` ghi nhận đầy đủ kết quả theo từng phase và status `passed`.
