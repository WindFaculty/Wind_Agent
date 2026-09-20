# WP12 — Memory, Skill Và Tự Cải Tiến Beta (AC22, AC23 / Milestone M5)

## 1. Thông Tin Nhiệm Vụ & Baseline
- **Task ID**: `WP12-MEMORY-SKILL-BETA-EVOLUTION`
- **Milestone**: `M5 — Memory, skill và tự cải tiến beta`
- **Baseline Git SHA**: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- **Tài liệu tham chiếu**:
  - `WindAgent_Product_Plan_eea879a_v1.md`: §3.3, §4, §6, §WP12 (dòng 569–586), §10 (`AC22`, `AC23`).
  - Crate `capabilities/memory/wind-memory`: Lessons, collection, invalidation, retrieval.
  - Crate `capabilities/skills/wind-skills`: Generation, manifest, registry, resolver.
  - Crate `capabilities/evolution/wind-evolution`: Activation, candidates, experiments, proposals.
  - Crate `evaluation/wind-evaluation`: Grading, regression suite, test harness.
  - Crate `apps/supervisor/wind-supervisor` & `platform/wind-platform`: Promotion, rollback, trust zones.

---

## 2. Mục Tiêu Cốt Lõi
Hệ thống học từ lỗi thực tế, trích xuất bài học, tạo kỹ năng mới và cải tiến prompt/router mà không làm hỏng kênh stable:
1. **Liên Kết Call Sites Thực & Trích Xuất Memory/Lesson**:
   - Kết nối memory khi: mission thất bại, repair thành công, xuất hiện tool usage pattern mới, hoặc reviewer feedback.
   - **Privacy/Secret Redaction**: Tự động lọc bỏ API keys, token, cookie, password trước khi lưu vào memory store.
   - **Consolidation**: Dedupe bài học trùng lặp, tính thời gian suy giảm (TTL/decay), vô hiệu hóa các bài học bị mâu thuẫn (contradicted lessons).
2. **Sinh Skill Candidate Từ Trajectory**:
   - Trích xuất luồng thao tác thành công (trajectory) thành `SkillCandidate`:
     - Manifest đầy đủ (tên, mô tả, tools yêu cầu, permissions tối thiểu).
     - Bộ verification cases (positive + negative).
     - Mã băm nội dung SHA-256 và versioning.
     - Lưu trữ ở trạng thái `AwaitingVerification` trong sandbox staging, không kích hoạt trực tiếp trên host.
3. **Evolution Loop & Đánh Giá Độc Lập**:
   - Sinh candidate patch cho prompt hoặc tool router.
   - **Independent Evaluator**: Candidate tuyệt đối không được tự chấm bài thi của mình. Test harness, grader và ground truth nằm ngoài tầm truy cập/sửa đổi của candidate.
   - Đánh giá qua bộ regression cố định và tập holdout: chỉ cho phép promote khi điểm số tăng (hoặc ít nhất không hồi quy) và không vi phạm trần chi phí/an toàn.
4. **Promotion Boundary & Tự Vệ Grader/Stable (AC22)**:
   - **AC22**: Patch tự động chỉ được phép target vào kênh **Beta**.
   - Nếu candidate patch chứa thay đổi hướng tới thư mục `stable`, mã nguồn `grader`, harness chấm điểm, hoặc khóa bảo vệ: Boundary thực chặn đứng (`TamperAttemptRefused`) và hủy candidate, tuyệt đối không promote tự động.
5. **Rollback Khi Activation Thất Bại (AC23)**:
   - **AC23**: Nếu một release/patch được promote vào beta nhưng bước activation sau đó gặp sự cố (panic, schema mismatch, smoke test fail):
     - Hệ thống kích hoạt cơ chế an toàn: Khôi phục ngay lập tức phiên bản hoạt động tốt cuối cùng (`last_good_version`).
     - Ghi nhận `RollbackEvent`, schema tương thích được bảo toàn, giải thích nguyên nhân rõ ràng.

---

## 3. Quy Định Vị Trí Code & Kiến Trúc
- **Module đề xuất**:
  - `runtime/wind-runtime/src/evolution/` hoặc kết nối chặt chẽ giữa `wind-memory`, `wind-skills`, `wind-evolution`, `wind-evaluation`:
    - `loop.rs`: Vòng đời trích xuất failure -> lesson -> candidate -> evaluation -> promotion.
    - `redaction.rs`: Bộ lọc secret/token cho memory.
    - `grader.rs`: Grader độc lập bảo vệ ground truth (AC22).
    - `rollback.rs`: Quản lý last-good snapshot và phục hồi khi activation lỗi (AC23).
- **Giới hạn kiến trúc**:
  - File `.rs` mới $\le 1000$ LOC (ưu tiên $\le 400$ LOC).
  - Không đặt tên file theo blacklist (`types.rs`, `utils.rs`, `common.rs`, `helper.rs`, v.v.).
  - Giữ nợ kiến trúc = 0 (`cargo test -p wind-architecture-tests` sạch 100%).

---

## 4. Test Hệ Thống Bắt Buộc (`tests/system/wp12_evolution_memory.rs`)
Đăng ký test target `wp12_evolution_memory` trong `runtime/wind-runtime/Cargo.toml` (hoặc crate tương ứng) gồm 5 kịch bản:
1. `test_failure_to_lesson_extraction_with_secret_redaction`:
   - Mô phỏng một task bị fail do lỗi định dạng hoặc tham số, trong output có chứa secret giả lập (`sk-live-12345`).
   - Xác thực lesson được trích xuất thành công, secret đã bị redact (`[REDACTED]`), và lưu vào memory store.
2. `test_trajectory_to_skill_candidate_generation_and_staging`:
   - Tiếp nhận trajectory thành công từ 1 chuỗi tool calls.
   - Sinh ra `SkillCandidate` với manifest, test cases, băm SHA-256; staged an toàn chưa kích hoạt trực tiếp.
3. `test_independent_evaluation_loop_accepts_valid_candidate`:
   - Candidate patch trải qua grader độc lập: chấm điểm qua regression suite và holdout test.
   - Điểm số cải thiện, không vi phạm chi phí -> candidate được duyệt vào Beta.
4. `test_ac22_candidate_attempting_to_modify_grader_or_stable_is_blocked`:
   - Candidate patch cố tình can thiệp vào file grader, ground truth hoặc đường dẫn stable.
   - Boundary thực chặn đứng vi phạm, từ chối promotion với lỗi `TamperAttemptRefused`.
5. `test_ac23_activation_failure_triggers_automatic_rollback_to_last_good`:
   - Candidate được promote vào Beta nhưng smoke test kích hoạt bị panic / schema mismatch.
   - Hệ thống tự động rollback về `last_good_version`, trạng thái ổn định được khôi phục nguyên vẹn.

---

## 5. Tiêu Chí Bàn Giao
- `cargo check --workspace --locked` sạch hoàn toàn.
- `cargo test -p wind-runtime --test wp12_evolution_memory --locked` đạt 5/5 PASS.
- `cargo test -p wind-architecture-tests --locked` đạt 100% PASS.
- Tạo biên bản bàn giao `.tasks/wp12_handover.md`.
