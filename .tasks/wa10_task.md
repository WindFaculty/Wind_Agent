# TASK ASSIGNMENT: WA10 — Production, nâng cấp và vận hành phục hồi

## 1. Bối cảnh & Vai trò
- Bạn là **Worker (OpenCode)** thực hiện toàn bộ bản kế hoạch kiến trúc cuối cùng **WA10**.
- **Antigravity** đóng vai trò **Orchestrator & Independent Reviewer**: sẽ kiểm tra độc lập toàn bộ diff, chạy test suites, kiểm tra gate WA10-T01 đến T06, và chỉ cho phép **tối đa 2 lần sửa lỗi** nếu chưa đạt tiêu chí nghiệm thu.
- Tài liệu kế hoạch đầy đủ đính kèm tại: `docs/development/target-v1/WA10-production-release.md`.
- Baseline đã hoàn tất và sạch tại commit `66bc2fa` (WA09 đã hoàn tất 100%).

---

## 2. Mục tiêu bắt buộc của WA10

1. **Supervisor Operations & Lifecycle** (`apps/supervisor/src/{bootstrap,updates,health,recovery}/`):
   - `bootstrap`: Khởi động supervisor an toàn, kiểm tra integrity, health, restart ceiling, diagnostics an toàn không lộ secrets/credentials.
   - `updates`: Kiểm tra release manifest, disk space, backup preconditions, schema version, drain tasks hoặc duy trì binary cho task đang chạy, atomic activation.
   - `health`: Readiness/liveness probes, crash-loop detection, degraded states.
   - `recovery`: Phục hồi khi supervisor/host gặp sự cố, rollback về last-good, xử lý emergency stop.

2. **Storage Backup, Restore & Multi-Store Reconciliation** (`platform/wind-platform` hoặc `platform/storage`):
   - `backup`: Snapshot nhất quán cho `wind.db`, `router.db`, artifact refs, schema versions, event watermarks. Không gom toàn bộ secrets vào backup archive mặc định.
   - `restore`: Phục hồi vào vùng cách ly, hủy bỏ (invalidate) các leases và ownership generation cũ, re-resolve credentials, rebuild index, đối soát router/external effects.
   - **Bất biến phục hồi (Recovery Invariant)**: Tuyệt đối **không** dùng snapshot cũ để blind replay các tác vụ external effects chưa rõ trạng thái (`OUTCOME_UNKNOWN`); phải đối soát hoặc giữ trạng thái chờ (WA10-T02 / S14).

3. **Bộ tài liệu vận hành Production** (`docs/operations/target-v1/`):
   - `installation.md`: Quy trình clean install, kiểm tra prerequisite, phân tách binaries/data/logs, xử lý path có khoảng trắng/Unicode.
   - `upgrade-rollback.md`: Ma trận nâng cấp, khả năng tương thích schema, diễn tập rollback binary + data, RPO/data loss.
   - `backup-restore.md`: Cơ chế backup đa store, snapshot nhất quán, restore và đối soát external effect.
   - `recovery-runbook.md`: Xử lý lỗi khởi động, task bị kẹt, thiếu artifact, hết đĩa, lỗi DB, router không phản hồi, emergency stop.
   - `incident-response.md`: Ứng phó nghi vấn vi phạm bảo mật/beta breach, thu hồi credential khẩn cấp.
   - `support-matrix.md`: Phân tầng maturity từng capability (coding/desktop stable, recording beta, Unreal experimental), yêu cầu phần cứng/GPU/OS.

4. **Tổng hợp Acceptance Scenarios S01–S16 & Release Gate** (`evaluation/release/`, `artifacts/evidence/target-v1/WA10/`):
   - Runner tổng hợp đầy đủ các kịch bản nghiệm thu kiến trúc đích từ S01 đến S16.
   - Release manifest gắn chặt digest SHA-256 đã kiểm thử và release notes chính thức.

5. **System Gate Matrix** (`tests/system/` hoặc tích hợp qua `wind-runtime`):
   - **WA10-T01**: Clean install, tampered artifact, uninstall -> Cài đặt artifact hợp lệ; phát hiện và chặn artifact bị tamper; chính sách giữ dữ liệu uninstall đúng.
   - **WA10-T02 / S14**: Restore khi external effect unknown -> Không blind replay; leases bị invalidate; index rebuild.
   - **WA10-T03 / S13**: Upgrade crash + schema rollback -> Release và schema nhất quán, đúng accepted digest.
   - **WA10-T04 / S15–S16**: Soak test + cạn kiệt tài nguyên (disk/budget) + compaction -> Hệ thống bounded, lý do rõ ràng, pins/grants/goals giữ vững.
   - **WA10-T05**: Emergency stop + supervisor recovery -> Revoke và dừng đúng semantics; ledger lưu vết đầy đủ.
   - **WA10-T06**: Toàn bộ S01–S16 trong scope phát hành -> Có runner và evidence; capability chưa hỗ trợ được ghi rõ.

6. **Catalog, Boundaries & Invariants**:
   - Cập nhật root `Cargo.toml` và `apps/cli/src/deps.rs` nếu có crate/module mới.
   - `python scripts/generate-capability-catalog.py --check` PASS.
   - `powershell -File scripts/check-deps.ps1 -SelfTest` PASS.
   - Giữ vững routing `p21_acceptance`.
   - Cập nhật đầy đủ `docs/development/target-v1/progress/WA10.md` với status `passed`.

---

## 3. Tiêu chí nghiệm thu (DoD) & Gate WA10

1. `cargo check --workspace` & `cargo test` PASS 100% (ngoại trừ issue pre-existing timing `g04_e2e::e2e_06`).
2. `cargo clippy --workspace --all-targets --all-features -- -D warnings`: 0 warnings, 0 errors.
3. `python scripts/generate-capability-catalog.py --check`: PASS.
4. `powershell -File scripts/check-deps.ps1 -SelfTest`: PASS.
5. 6 Gates WA10-T01..T06 đều pass với test suite độc lập.
6. File `docs/development/target-v1/progress/WA10.md` ghi nhận đầy đủ kết quả theo từng phase và status `passed`.
