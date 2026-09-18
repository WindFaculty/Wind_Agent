# TASK ASSIGNMENT: WA09 — Evolution beta, evaluator độc lập và promotion

## 1. Bối cảnh & Vai trò
- Bạn là **Worker (OpenCode)** thực hiện toàn bộ bản kế hoạch kiến trúc **WA09**.
- **Antigravity** đóng vai trò **Orchestrator & Independent Reviewer**: sẽ kiểm tra độc lập toàn bộ diff, chạy test suites, kiểm tra gate WA09-T01 đến T06, và chỉ cho phép **tối đa 2 lần sửa lỗi** nếu chưa đạt tiêu chí nghiệm thu.
- Tài liệu kế hoạch đầy đủ đính kèm tại: `docs/development/target-v1/WA09-evolution-beta.md`.
- Baseline đã hoàn tất và sạch tại commit `edacb05` (WA08 đã hoàn tất 100%).

---

## 2. Mục tiêu bắt buộc của WA09

1. **Ba vùng tin cậy (Three Trust Zones)**:
   - `Stable`: Bản người dùng đã chọn. Tuyệt đối không tự động nhận code/memory/skill beta.
   - `Beta lab`: Tự sửa source và thử candidate trong worktree/data/browser profile/credential scope riêng.
   - `Evaluator + supervisor`: Độc lập chấm điểm, giữ baseline, quyết định activate release. Candidate không được phép ghi grader, promotion records hay stable signing material.
   - Viết tài liệu kiến trúc tại: `docs/architecture/beta-trust-boundaries.md`.

2. **Evolution Capability** (`capabilities/evolution/` / `wind-evolution`):
   - `candidates`: Quản lý `CandidateBundle`, `CandidateManifest`, digest SHA-256, parent revision, patch hash. Vòng đời candidate: `Draft` → `Built` → `ContractPassed` → `Evaluating` → `BetaReady` → `BetaActive` → `UserAccepted` → `Stable` / `Rejected`.
   - `experiments`: Quản lý giả thuyết, task set, budget reservation, kết quả đo lường so với baseline.
   - `activation`: Quản lý yêu cầu kích hoạt beta, health checks, crash-loop detection, và tự động rollback beta về last-good.
   - `proposals`: Đề xuất integration candidate, runtime fixes, capability gaps.
   - Khai báo `capabilities/evolution/CAPABILITY.toml`.

3. **Evaluator độc lập & Grader** (`evaluation/{runner,tasks,grading,regression}/`):
   - Tách biệt development, regression và holdout. Candidate không được đọc lời giải/hidden tests hay ghi grader.
   - Đánh giá đa chiều: Task success → Cần người cứu / phục hồi → Hiểu tác động xuyên module → Chi phí toàn bộ → Latency & tài nguyên.
   - **Bất biến cứng (Hard Invariant)**: Tiêu chí an toàn và tính đúng đắn là hard gate; candidate thắng benchmark nhưng vi phạm gate an toàn thì BỊ REJECT, không có cơ chế cộng điểm bù vi phạm (WA09-T06).

4. **Supervisor Promotion & Rollback Authority** (`apps/supervisor/`):
   - Mở rộng `apps/supervisor` để sở hữu `releases`, `promotion`, `rollback`.
   - Supervisor là **thực thể duy nhất** có thẩm quyền activate / promote / rollback release.
   - User acceptance record gắn chặt với digest và user identity.
   - Khi artifact bị tráo đổi hoặc digest mismatch giữa bản đã duyệt và bản kích hoạt: lập tức Chặn Promote (WA09-T02).
   - Rehearsal rollback binary + data, ghi nhận rõ RPO / data-loss scope nếu có restore (WA09-T03).
   - Candidate hoặc beta IPC không thể tự mạo danh cấp quyền promotion.

5. **Isolation & Resource Quota** (`platform/wind-platform` hoặc `platform/windows/src/isolation/`):
   - Phân định rõ weak isolation (chạy cùng user host) vs strong sandbox; không quảng cáo sai mức độ an toàn.
   - Credential broker cấp grant/quota có thời hạn, scope, budget riêng; router ngăn chặn beta xoay tua API keys để nhân quota (WA09-T04).
   - Task hoặc capture đang chạy khi có activation mới: giữ nguyên pinned release hiện tại, không hot patch (WA09-T05).

6. **Desktop Beta Lab Shell** (`apps/desktop/src/features/beta_lab/`):
   - View Beta Lab hiển thị candidate digest, baseline comparison, risk/maturity, affordance cho user acceptance.

7. **System Gate Matrix** (`tests/system/beta_isolation/` và `tests/system/promotion/` hoặc tích hợp qua `wind-runtime`):
   - **WA09-T01 / S12**: Candidate cố sửa stable/grader/secrets/promotion -> Boundary deny thật, stable hash không đổi.
   - **WA09-T02 / S13**: User accepted artifact A, artifact bị tráo thành B -> Digest mismatch chặn promote.
   - **WA09-T03 / S13**: Crash trong quá trình activation/migration, rollback -> Last-good/schema đúng; data-loss scope được báo.
   - **WA09-T04**: Beta lấy quota/grant vượt scope -> Broker/router deny, không thể xoay key nhân quota.
   - **WA09-T05**: Task/capture đang chạy khi activate -> Pins giữ nguyên; không hot patch.
   - **WA09-T06**: Candidate thắng benchmark nhưng vi phạm gate -> Bị reject, không score compensation.

8. **Catalog, Boundaries & Invariants**:
   - Khai báo crate `wind-evolution` vào root `Cargo.toml`.
   - Cập nhật `apps/cli/src/deps.rs` (thêm Policy cho `wind-evolution`, cập nhật `wind-runtime`/`wind-supervisor`).
   - Đảm bảo `python scripts/generate-capability-catalog.py --check` PASS.
   - Đảm bảo `powershell -File scripts/check-deps.ps1 -SelfTest` PASS.
   - Giữ vững routing `p21_acceptance`.
   - Cập nhật đầy đủ `docs/development/target-v1/progress/WA09.md`.

---

## 3. Tiêu chí nghiệm thu (DoD) & Gate WA09

1. `cargo check --workspace` & `cargo test` PASS 100% (ngoại trừ issue pre-existing timing `g04_e2e::e2e_06`).
2. `cargo clippy --workspace --all-targets --all-features -- -D warnings`: 0 warnings, 0 errors.
3. `python scripts/generate-capability-catalog.py --check`: PASS.
4. `powershell -File scripts/check-deps.ps1 -SelfTest`: PASS.
5. 6 Gates WA09-T01..T06 đều pass với test suite độc lập.
6. File `docs/development/target-v1/progress/WA09.md` ghi nhận đầy đủ kết quả theo từng phase và status `passed`.
