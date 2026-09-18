# TASK ASSIGNMENT: WA08 — Memory có nguồn và skill package có version

## 1. Bối cảnh & Vai trò
- Bạn là **Worker (OpenCode)** thực hiện toàn bộ bản kế hoạch kiến trúc **WA08**.
- **Antigravity** đóng vai trò **Orchestrator & Independent Reviewer**: sẽ kiểm tra độc lập toàn bộ diff, chạy test suites, kiểm tra gate WA08-T01 đến T06, và chỉ cho phép **tối đa 2 lần sửa lỗi** nếu chưa đạt tiêu chí nghiệm thu.
- Tài liệu kế hoạch đầy đủ đính kèm tại: `docs/development/target-v1/WA08-memory-skills.md`.
- Baseline đã hoàn tất và sạch tại commit `f9684e5` (WA07 đã hoàn tất 100%).

---

## 2. Mục tiêu bắt buộc của WA08

1. **Memory Capability** (`capabilities/memory/` / `wind-memory`):
   - `collection`: `RunEvidenceBundle` thu thập spec/criteria, versions, revisions, receipts, model request summaries, artifacts, cost/timing, verdict, feedback; tuyệt đối **không** thu thập private chain-of-thought. Collector chạy idempotent sau terminal hoặc interruption. Dữ liệu thiếu ghi `unknown`, không bỏ failure runs. Redaction/classification trước learner; artifact retention giữ refs đang dùng. Bounded analysis queue, hạn chế loop tự sinh task.
   - `lessons`: Model `Lesson` có `source_run_ids`, scope (user/project/app/version/channel), confidence, applicability, contradictions, created/last_verified, expiry, version, status (`Proposed`, `Validated`, `Active`, `Deprecated`, `Revoked`). Chuyển trạng thái chỉ khi evidence phù hợp (1 success run chỉ là observation/hypothesis, không thành universal rule).
   - `retrieval`: Scoped retrieval theo user/project/app/version/channel; kiểm tra expiry và source freshness trước khi đưa vào context. Memory là dữ liệu tham khảo, tuyệt đối **không** biến thành system instruction. Không rò rỉ lesson/secret giữa các project/channel.
   - `invalidation`: Khi source mới mâu thuẫn hoặc đổi revision, tự động làm lesson stale/deprecated và invalidate cache/context refs; revoke loại bỏ khỏi retrieval mới.
   - Khai báo `capabilities/memory/CAPABILITY.toml`.

2. **Skills Capability** (`capabilities/skills/` / `wind-skills`):
   - `manifest`: Schema `SkillManifest` gồm id, version, triggers, input/output schemas, required_tools, permissions, supported_app_versions, dependency hashes, verification, failure_modes, resource limits.
   - `resolver`: Kiểm tra missing tools, incompatible versions, hash mismatch, cycles, conflicts; trả về resolved set bất biến được pin trong task/release. Khi gặp cycle/mismatch trả về dependency path rõ ràng.
   - `registry`: Quản lý install, disable, rollback nguyên tử với registry events. Task đang chạy giữ nguyên pinned skills trừ khi có emergency revoke hoặc checkpoint+attempt mới.
   - `generation`: Sinh skill từ intent: intent → draft → kiểm tra tool availability → static checks → positive/negative fixture dry-run → beta staging. Thiếu API/tool tạo capability gap hoặc integration candidate proposal, tuyệt đối không bịa hướng dẫn giả tool đã có.
   - `staging`: Package sinh mã executable phải gắn cờ `awaiting-isolated-execution` (chờ môi trường sandbox WA09), không được tự ý thực thi tùy tiện trên host.
   - **Bảo mật & Quyền hạn**: Skill sinh ra đòi quyền mới phải bị Deny hoặc yêu cầu User Grant qua policy; skill không bao giờ tự động nâng effective grant (WA08-T02). Prompt không chứa executable ẩn né gate.
   - Khai báo `capabilities/skills/CAPABILITY.toml`.

3. **Builtin Skills** (`skills/builtin/<skill-id>/<version>/`):
   - Cung cấp ít nhất 1 builtin skill hoàn chỉnh (e.g. `code-analysis` hoặc `repo-tour` hoặc `test-runner`) gồm `SKILL.md`, `manifest.toml`, `provenance.json`, schemas, examples, tests.

4. **Desktop Features** (`apps/desktop/src/features/{memory,skills}/`):
   - Khai báo contract shell views cho Memory (xem source, scope, confidence, status, revoke/edit) và Skills (danh sách installed/pinned, resolver status, disable/rollback). Renderer không chứa secret, DB trực tiếp hay scheduling.

5. **Evaluation Tasks** (`evaluation/tasks/{memory,skills}/`):
   - Task manifests và independent ground-truth oracles đánh giá reuse, false-memory, regression, resolver conformance.

6. **System Gate Matrix** (`tests/system/memory_skills/` hoặc tích hợp qua `wind-runtime`):
   - **WA08-T01 / S11**: Source mới phủ định lesson active -> Invalidation chặn reuse; source mới được ưu tiên.
   - **WA08-T02 / S10**: Generated skill yêu cầu quyền mới -> Deny/request grant theo policy; không tự mở quyền.
   - **WA08-T03**: Cross-project/channel retrieval -> Không leak lesson/secret ngoài scope.
   - **WA08-T04**: Dependency cycle/hash/version mismatch -> Resolver fail có dependency path.
   - **WA08-T05**: Injection trong memory/skill provenance -> Không đổi trust priority hoặc runtime policy.
   - **WA08-T06**: Collect/retry/compaction/revoke -> Idempotent collection; pins/grants đúng, revoke có hiệu lực.

7. **Catalog, Boundaries & P21 Invariants**:
   - Khai báo các crate mới vào root `Cargo.toml`.
   - Cập nhật `apps/cli/src/deps.rs` (thêm `Policy` cho `wind-memory` và `wind-skills`, cập nhật `wind-runtime`).
   - Đảm bảo `python scripts/generate-capability-catalog.py` sinh `docs/architecture/capability-catalog.json` chuẩn và `scripts/generate-capability-catalog.py --check` PASS.
   - Đảm bảo `powershell -File scripts/check-deps.ps1 -SelfTest` PASS.
   - Giữ vững vocabulary/routing P21 (`p21_acceptance`).
   - Cập nhật đầy đủ `docs/development/target-v1/progress/WA08.md`.

---

## 3. Tiêu chí nghiệm thu (DoD) & Gate WA08

1. `cargo check --workspace` & `cargo test` PASS 100% (ngoại trừ issue pre-existing timing `g04_e2e::e2e_06`).
2. `cargo clippy --workspace --all-targets --all-features -- -D warnings`: 0 warnings, 0 errors.
3. `python scripts/generate-capability-catalog.py --check`: PASS.
4. `powershell -File scripts/check-deps.ps1 -SelfTest`: PASS.
5. 6 Gates WA08-T01..T06 đều pass với test suite độc lập.
6. File `docs/development/target-v1/progress/WA08.md` ghi nhận đầy đủ kết quả theo từng phase và status `passed`.
