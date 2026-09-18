# TASK ASSIGNMENT: Task 0 — Baseline Freeze & Feature Inventory (F01–F26)

## 1. Bối cảnh & Vai trò
- Bạn là **Worker (OpenCode)** thực hiện nhiệm vụ đầu tiên: Khảo sát mã nguồn, đóng băng baseline và lập bảng Feature Inventory toàn diện cho 26 nhóm tính năng (F01 đến F26).
- **Antigravity** là **Orchestrator & Independent Reviewer**: sẽ kiểm tra độc lập các file artifacts được sinh ra, đối soát đường dẫn source code và xác nhận tính chính xác của inventory.
- Tài liệu quy định kiểm thử gốc: `WindAgent_Feature_Test_Prompt.md` (đặc biệt Mục 2, Mục 3, Mục 4 F01–F26, Mục 7).
- Tài liệu kiến trúc đích: `WindAgent_Target_Architecture_v1.md`.

---

## 2. Ràng buộc bất biến (Hard Constraints)
1. **Tuyệt đối KHÔNG sửa đổi production logic**; không xóa, không reset working-tree. Giữ nguyên trạng thái uncommitted (`g00.md`-`g04.md` deleted, `WindAgent_Feature_Test_Prompt.md` untracked).
2. **Tuyệt đối KHÔNG chạy**: `git commit`, `git push`, `git reset`, `git clean`.
3. Khảo sát thực tế trong cây thư mục (`apps/`, `crates/`, `capabilities/`, `platform/`, `evaluation/`, `tests/`) bằng công cụ tìm kiếm (`rg`, file listing) thay vì phỏng đoán.
4. Mọi đánh giá `IMPLEMENTED`, `PARTIAL`, `NOT_IMPLEMENTED` phải có bằng chứng đường dẫn file/module cụ thể trong repo.

---

## 3. Các đầu ra bắt buộc phải tạo

Thư mục lưu trữ: `artifacts/feature-validation/run_20260918_v1/`

### 1. `manifest.json`
Ghi nhận đầy đủ metadata baseline:
- `run_id`: `"run_20260918_v1"`
- `commit_sha`: `"219a36595d87756de6fb1951ce852e93ea990dcf"`
- `branch`: `"main"`
- `dirty_state`: `["D g00.md", "D g01.md", "D g02.md", "D g03.md", "D g04.md", "?? WindAgent_Feature_Test_Prompt.md"]`
- `os`: `"Microsoft Windows NT 10.0.26200.0 (Windows 11)"`
- `cpu`: `"Intel(R) Core(TM) i7-14650HX (16 cores, 24 logical processors)"`
- `ram_gb`: 31.6
- `rustc`: `"rustc 1.97.1 (8bab26f4f 2026-07-14)"`
- `cargo`: `"cargo 1.97.1 (c980f4866 2026-06-30)"`
- `timestamp`: `<ISO-8601 UTC timestamp hiện tại>`
- `test_plan_source`: `"WindAgent_Feature_Test_Prompt.md"`

### 2. `feature_inventory.csv`
Liệt kê chi tiết toàn bộ các feature từ F01 đến F26 theo đúng cấu trúc Mục 2 của `WindAgent_Feature_Test_Prompt.md`:
Header: `Feature ID,Requirement/section,Code owner/entrypoint thực tế,Maturity,Test hiện có,Gaps`
- Phải bao phủ đủ 26 feature: F01, F02, F03, F04, F05, F06, F07, F08, F09, F10, F11, F12, F13, F14, F15, F16, F17, F18, F19, F20, F21, F22, F23, F24, F25, F26.
- Với các feature PARTIAL, tách rõ requirement con.
- Cột `Code owner/entrypoint thực tế`: Chỉ ra file/crate thực tế chịu trách nhiệm (ví dụ `apps/desktop-host/src/...`, `capabilities/agent/...`, `platform/storage/...`, v.v.).
- Cột `Maturity`: Chỉ được nhận 1 trong 4 giá trị: `IMPLEMENTED`, `PARTIAL`, `NOT_IMPLEMENTED`, `UNKNOWN`.
- Cột `Test hiện có`: Liệt kê test file hiện có kiểm thử phần này (hoặc `None` nếu chưa có).
- Cột `Gaps`: Mô tả các khoảng trống cần bổ sung testcase hoặc implementation còn thiếu.

### 3. `requirements_traceability.csv`
Header: `Requirement ID,Feature ID,Architecture Section,Source Files,Existing Tests,Target Test Level`
- Ánh xạ chi tiết từng testcase sub-item (ví dụ: `F01-01`, `F01-02`, ..., `F26-06`) tới file nguồn và cấp độ kiểm thử mục tiêu (`unit`, `contract`, `integration`, `multiprocess-integration`, `system-gate`, `e2e`).

### 4. `test_cases.json`
Catalog danh sách JSON các ca kiểm thử theo cấu trúc định nghĩa ở Mục 7 của `WindAgent_Feature_Test_Prompt.md`:
```json
[
  {
    "case_id": "F01-01",
    "feature_id": "F01",
    "requirement": "Dựng dependency graph thực tế; cycle/forbidden dependency được chặn bởi gate",
    "priority": "Critical",
    "test_level": "unit/gate",
    "preconditions": "...",
    "target_crate_or_path": "...",
    "expected_outcome": "...",
    "oracle": "...",
    "status": "NOT_RUN"
  }
]
```
Bao phủ tất cả các ca kiểm thử F01-01 đến F26-06.

### 5. `commands.jsonl`
Ghi lại lệnh chạy khảo sát baseline `cargo check --workspace` vào file `artifacts/feature-validation/run_20260918_v1/commands.jsonl`:
Format JSON line: `{"command": "cargo check --workspace", "exit_code": 0, "timestamp": "..."}`

---

## 4. Hướng dẫn thực thi
1. Dùng `rg`, `cargo metadata --format-version 1 --no-deps`, hoặc `Get-ChildItem` để rà soát vị trí mã nguồn thực tế của từng feature.
2. Viết file `manifest.json`, `feature_inventory.csv`, `requirements_traceability.csv`, `test_cases.json`, `commands.jsonl` vào thư mục `artifacts/feature-validation/run_20260918_v1/`.
3. Chạy `cargo check --workspace` để xác nhận trạng thái build baseline và ghi exit code vào `commands.jsonl`.
4. Báo cáo ngắn gọn kết quả và danh sách file đã tạo để Antigravity review.
