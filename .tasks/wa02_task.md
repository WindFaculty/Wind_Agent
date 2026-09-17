# TASK ASSIGNMENT: WA02 — Gom mã theo capability và ownership

## 1. Bối cảnh & Vai trò
- Bạn là **Worker (OpenCode)** thực hiện toàn bộ bản kế hoạch kiến trúc **WA02**.
- **Antigravity** đóng vai trò **Orchestrator & Independent Reviewer**: sẽ kiểm tra độc lập toàn bộ diff, chạy test suites, kiểm tra gate WA02-T01 đến T05, và chỉ cho phép **tối đa 2 lần sửa lỗi** nếu chưa đạt tiêu chí nghiệm thu.
- Tài liệu kế hoạch đầy đủ đính kèm tại: `docs/development/target-v1/WA02-capability-ownership.md`.
- Bản đồ migration và batch tại: `docs/architecture/target-v1/migration-map.md`.
- Baseline đã khóa và sạch tại commit `f945c39` (WA01 đã hoàn tất 100%).

---

## 2. Mục tiêu bắt buộc của WA02

Tổ chức lại layout mã nguồn từ kiến trúc phân tầng cũ (`core/*`, god-package `wind-adapters`) sang kiến trúc hướng capability (`capabilities/*`, `services/router/`, `kernel/`, `platform/*`), đảm bảo AI tìm được owner, contract, logic và test trong một vùng nhỏ, đồng thời **giữ nguyên 100% behavior baseline và invariants đã đạt ở WA01**.

---

## 3. Các giai đoạn thực thi (Chi tiết từ WA02.P1 đến WA02.P5)

### Giai đoạn P1 — Khóa boundary và batch migration
- Xác định rõ mỗi state machine/table/API có đúng một write owner và transaction boundary:
  - Agent sở hữu turn/task state machine.
  - Execution sở hữu tool pipeline, operation lifecycle, verification result.
  - Workspace sở hữu file/artifact resource authority.
  - Security sở hữu approvals/grants.
  - Router sở hữu request lifecycle, retry policy, quota pool, provider health.
- Chốt kernel tối thiểu (`kernel/wind-kernel`).

### Giai đoạn P2 — Di chuyển nền tảng và Router
- Chuyển `core/kernel/wind-kernel` -> `kernel/wind-kernel`.
- Tổ chức `platform/` rõ ràng theo mechanics dùng chung: `platform/{windows,storage,observability}` (hoặc modules tương ứng bên trong `wind-platform`).
- Cấu trúc `services/router/` hợp nhất client/server/contract; đảm bảo UI/host chỉ kéo contract/client, không phụ thuộc transitive vào server/provider internals.
- Đảm bảo provider health và quota/retry duy nhất thuộc router (theo kết quả WA01).

### Giai đoạn P3 — Di chuyển capabilities theo feature
- Tạo và chuyển các package theo thứ tự batch B2, B3, B4:
  - `capabilities/workspace/`: Quản lý workspace, artifact adapters, path authority.
  - `capabilities/security/`: Quản lý grants, policy, approval invariants.
  - `capabilities/intelligence/`: Quản lý context, index, code intelligence.
  - `capabilities/execution/`: Quản lý tooling, pipeline, verification engine.
  - `capabilities/agent/`: Quản lý agent, session, turn state machine.
- Tách dần `adapters/wind-adapters` về từng capability tương ứng. Sử dụng forwarding shim tạm thời nếu cần thiết để đảm bảo không làm gãy các consumers đang chạy.
- Cập nhật `Cargo.toml` workspace members, đường dẫn path dependencies trong toàn bộ workspace.

### Giai đoạn P4 — Catalog và navigation cho AI
- Tạo file bản đồ gốc: `ARCHITECTURE.md` tại thư mục root mô tả tổng quan layout mới, vị trí từng capability.
- Tạo `CAPABILITY.toml` (hoặc manifest metadata) cho từng capability owner: ID, root path, public entrypoints, owned tables, test commands.
- Tạo script phát sinh catalog: `scripts/generate-capability-catalog.py` sinh ra `docs/architecture/capability-catalog.json` có tính tất định (deterministic, không sinh timestamp gây git drift vô nghĩa).
- Thử nghiệm navigation review: Đảm bảo có thể định vị chính xác owner và test mà không cần quét toàn bộ repo.

### Giai đoạn P5 — Gỡ legacy và đóng migration
- Cập nhật file tài liệu `tests/README.md` trỏ đúng vào layout và cấu trúc test mới.
- Rà soát các forwarding shims: Gỡ bỏ các shims không còn active consumer.
- Cập nhật nhật ký migration ledger và file `docs/development/target-v1/progress/WA02.md`.

---

## 4. Tiêu chí nghiệm thu (DoD) & Gate WA02

Để được Antigravity Reviewer nghiệm thu (PASS), sản phẩm của bạn phải đáp ứng đầy đủ:

1. **WA02-T01 (Baseline Không Đổi)**:
   - `cargo test --workspace` (hoặc các test suite tương ứng) PASS 100%. Toàn bộ 46+ tests platform, 23+ tests adapter/execution, router tests, turn state machine tests giữ nguyên semantics.
   - `cargo clippy --workspace --all-targets -- -D warnings`: 0 warnings, 0 errors.
2. **WA02-T02 (Không Phá Vỡ Invariants)**:
   - Invariants: Path authority, single SQLite writer, single retry owner, stream commitment barrier không bị vi phạm.
3. **WA02-T03 (Catalog Xác Thực)**:
   - `ARCHITECTURE.md` và `scripts/generate-capability-catalog.py` hoạt động chính xác.
4. **WA02-T04 (Cập Nhật Tài Liệu)**:
   - `tests/README.md` và `docs/development/target-v1/progress/WA02.md` được cập nhật đầy đủ.

---

## 5. Ràng buộc quan trọng
- Thực hiện từng bước cẩn thận, đảm bảo `cargo check` compile được sau mỗi batch.
- Không sửa schema semantics của `wind.db` hay thay đổi format dữ liệu.
- Sau khi hoàn thành, xuất báo cáo tổng kết chi tiết: danh sách file di chuyển/tạo mới, kết quả chạy test và các gate đã đạt.
