# TASK ASSIGNMENT: WA04 — Task DAG, worker và quản lý tài nguyên

## 1. Bối cảnh & Vai trò
- Bạn là **Worker (OpenCode)** thực hiện toàn bộ bản kế hoạch kiến trúc **WA04**.
- **Antigravity** đóng vai trò **Orchestrator & Independent Reviewer**: sẽ kiểm tra độc lập toàn bộ diff, chạy test suites, kiểm tra gate WA04-T01 đến T06, và chỉ cho phép **tối đa 2 lần sửa lỗi** nếu chưa đạt tiêu chí nghiệm thu.
- Tài liệu kế hoạch đầy đủ đính kèm tại: `docs/development/target-v1/WA04-delegation-resources.md`.
- Baseline đã hoàn tất và sạch tại commit `9c9c9da` (WA03 đã hoàn tất 100%).

---

## 2. Mục tiêu bắt buộc của WA04

Một agent chính giao task con bền vững, Rust scheduler quyết định dispatch, lease và budget:
- Worker trả artifact/evidence; parent không tự ý merge chỉ vì worker báo done.
- Resource arbitration và fencing token bảo vệ tài nguyên chống ghi đè/xung đột.
- Giữ vững 100% invariants và baseline WA01/WA02/WA03.

---

## 3. Các giai đoạn thực thi (Chi tiết từ WA04.P1 đến WA04.P5)

### Giai đoạn P1 — Task/assignment contracts và persistence
- Mở rộng TaskSpec trong `capabilities/agent`: parent_id, goal/constraints/criteria, inputs, resources, budget/deadline, recovery policy.
- Định nghĩa `task_edges` (artifact input/output contracts) và `DagValidator`: phát hiện cycle, missing dependency, depth overflow.
- Định nghĩa `Assignment`: role/scope/grants/deadline/reservation/generation; `WorkerResult` (Artifact + Evidence + Status + generation).
- Bổ sung migration/store bền vững cho tasks/attempts/edges/assignments.

### Giai đoạn P2 — Scheduler, worker lifecycle và fencing
- Triển khai Scheduler trong `capabilities/agent`: ready queue bounded, fairness, dependency satisfaction, worker count/depth limits.
- Lease management & CAS Fencing: acquire/renew assignment lease với generation; kết quả gửi muộn (late result) bị fence, không ghi đè winner.
- Xử lý parent restart: Tái dựng graph/leases, reconcile running children trước khi cấp assignment mới. Cancellation truyền xuống children.

### Giai đoạn P3 — Resource arbitration và tích hợp kết quả
- Mô hình Resource trong `capabilities/workspace`: Resource identity toàn cục, Resource Lease cho workspace/files/editor/browser/desktop.
- Cơ chế Fencing token & deadlock detection: Hai worker tranh chấp cùng resource phải bị serialize hoặc báo conflict, không để mất dữ liệu.
- Merge & verify pipeline: Kiểm tra base, conflict, test và scope trước khi merge artifact vào parent.

### Giai đoạn P4 — Budget, context và nhiệm vụ dài
- Quản lý Budget phân cấp: Reserve budget từ parent atomically trước khi dispatch child, settle theo actual usage, child retry không reserve kép.
- Deadline child nằm gọn trong parent; sử dụng router quota chung.
- Context Compaction: Giữ goal, constraints, decisions, outstanding work, source refs, grants, budget và pinned versions.

### Giai đoạn P5 — Multi-worker acceptance (Gates WA04-T01 đến T06)
- Xây dựng test suite kiểm thử toàn diện:
  - **WA04-T01 (S04)**: Worker lease hết hạn rồi trả kết quả muộn -> Late result bị fence, winner không đổi.
  - **WA04-T02 (S05)**: Hai worker xung đột tài nguyên -> Conflict/serialization, không mất dữ liệu.
  - **WA04-T03 (S15)**: Child retry, usage unknown, hết budget -> Không reserve kép, không vượt budget policy.
  - **WA04-T04 (S16)**: Compaction + parent restart -> Goal, grants, pins, remaining work giữ nguyên.
  - **WA04-T05**: Process treo khi lease hết -> Giữ occupancy cho đến khi xác nhận dừng.
  - **WA04-T06**: Cycle / depth overflow / cancel tree -> Bị reject trước scheduling, không spawn vô hạn.
- Cập nhật `docs/development/target-v1/progress/WA04.md`.

---

## 4. Tiêu chí nghiệm thu (DoD) & Gate WA04

1. `cargo check --workspace` & `cargo test` PASS 100%.
2. `cargo clippy --workspace --all-targets --all-features -- -D warnings`: 0 warnings, 0 errors.
3. `python scripts/generate-capability-catalog.py --check`: PASS.
4. `powershell -File scripts/check-deps.ps1 -SelfTest`: PASS.
5. File `docs/development/target-v1/progress/WA04.md` ghi nhận đầy đủ kết quả theo từng phase và status `passed`.
