# WP12 — Handover: Memory, Skill Và Tự Cải Tiến Beta (AC22, AC23 / Milestone M5)

## 1. Định Danh
- **Task ID**: `WP12-MEMORY-SKILL-BETA-EVOLUTION`
- **Milestone**: `M5 — Tự cải tiến có kiểm soát`
- **Baseline Git SHA**: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- **Candidate**: working tree chưa commit, dựng trên baseline (kế thừa các thay đổi WP01–WP11 chưa commit).
- **Acceptance**: `AC22`, `AC23`; Product Plan §3.3, §4, §6, §WP12 (dòng 566–586), §10 (dòng 650–651), §11.
- **Vị trí**: `runtime/wind-runtime/src/evolution/` (đúng module đề xuất trong task §3).

## 2. Phạm Vi & Kiến Trúc
Thêm module production `wind_runtime::evolution` — call site thực nối `wind-memory`, `wind-skills`, `wind-evolution`, `wind-evaluation`:
(đưa 4 crate capabilities từ dev-dependency lên normal dependency của `wind-runtime`; lock không đổi vì đã có sẵn).

```text
redaction.rs  SecretRedactor: prefix (sk-live-/ghp_/xoxb-/AKIA/AIza/eyJ/…) + marker
              (token/password/api_key/authorization/cookie…) -> [REDACTED]; giữ whitespace/punctuation.
memory.rs     LearningTrigger {MissionFailure, RepairSucceeded, ToolUsagePattern, ReviewerFeedback};
              OutcomeEvidence -> LessonExtraction (lesson đã redact, có scope/source/TTL);
              MemoryLearningLoop.observe + consolidate (dedupe theo statement+scope, TTL decay, deprecate contradicted).
skills.rs     Trajectory/TrajectoryStep -> SkillCandidate {manifest đầy đủ, VerificationCases
              positive+negative, content_hash SHA-256 qua wind_evolution::digest::sha256_hex};
              SkillStagingArea stage ở AwaitingVerification, active_on_host() luôn rỗng (sandbox-only).
grader.rs     GraderBoundary (AC22): protected artifacts/prefix + nhận diện segment
              stable/grader/ground_truth/oracle/holdout/harness/promotion;
              attempt_patch -> TamperAttempt ("TamperAttemptRefused") TRƯỚC khi chạy test;
              IndependentEvaluator: regression+holdout cố định, baseline cùng điều kiện,
              hard gate + regression + cost budget -> chỉ promote beta khi đạt (AC22 promotion half);
              EvaluationOutcome::as_evaluation_pass() -> wind_evolution::candidates::EvaluationPass
              cho CandidateBundle::mark_beta_ready (nối vòng đời WA09).
rollback.rs   RollbackManager (AC23): promote_beta chỉ nhận kênh beta & từ chối stable;
              activate(smoke) -> rollback last-good ngay khi panic/schema mismatch/smoke fail,
              ghi RollbackEvent {reason, schema_compatible:true, restored_version/digest}.
loop.rs       EvolutionLoop: learn_from_outcome -> learn_skill -> evaluate_candidate -> promote_and_activate.
mod.rs        Re-export tường minh (không glob), docs kiến trúc.
```

Ràng buộc kiến trúc: mọi file mới < 700 LOC (lớn nhất `grader.rs` 485; `memory.rs` 398, `skills.rs` 354,
`redaction.rs` 295, `rollback.rs` 265, `loop.rs` 201); không tên file blacklist; `architecture-debt.toml` giữ rỗng;
`cargo test -p wind-architecture-tests --locked` sạch 100%.

## 3. Hành Vi Trước → Sau
- **Trước**: `wind-memory`/`wind-skills`/`wind-evolution`/`wind-evaluation` chỉ được dùng trong test WA08/WA09;
  chưa có call site production trích lesson từ failure, chưa sinh `SkillCandidate` từ trajectory,
  chưa có boundary thực chặn candidate sửa grader/stable, chưa có auto-rollback sau activation fail.
- **Sau**:
  1. **Failure → lesson có redaction**: `MemoryLearningLoop::observe` lọc API key/token/cookie/password trước khi lưu;
     `api_key=sk-live-12345` trong output trở thành `api_key=[REDACTED]`; lesson giữ scope/revision/source/expiry;
     `consolidate` dedupe bài học trùng, TTL decay (`expires_at_ms`) và deprecate bài bị mâu thuẫn.
  2. **Trajectory → SkillCandidate**: luồng tool call thành công -> manifest (id/version/triggers/tools/permissions tối thiểu),
     bộ verification positive+negative, `content_hash` SHA-256 bất biến; staged `AwaitingVerification`,
     `active_on_host()` rỗng — không kích hoạt trên host.
  3. **Independent evaluator**: candidate và baseline chạy cùng task set/config/budget/môi trường;
     holdout không cho candidate đọc (`HoldoutGuard`); hard gate + `regression` + budget quyết định;
     candidate cải tiến được nhận vào beta, candidate regression bị từ chối dù rẻ/nhanh hơn;
     verdict được bind vào digest của `CandidateBundle` (`as_evaluation_pass` -> `mark_beta_ready` -> `BETA_READY`).
  4. **AC22**: patch target `evaluation/grader/*`, ground truth, `evaluation/tasks/holdout/*`,
     `release/stable/*`, `*\stable\*` đều bị `TamperAttemptRefused`; digest protected không đổi;
     không một test nào chạy (chứng minh bằng `PanicRunner`). Kênh target không phải `beta` cũng bị chặn.
  5. **AC23**: promote beta rồi activation panic/schema mismatch/smoke fail -> `last_good_version` được phục hồi,
     trạng thái active trở về last-good, `RollbackEvent` ghi lý do rõ ràng và `schema_compatible = true`.

## 4. Files Đã Đọc / Đã Thay Đổi
- **Đọc**: `WindAgent_Product_Plan_eea879a_v1.md` (§3.3, §4, §6, §WP12, §10 AC22/AC23, §11);
  `capabilities/memory/wind-memory/src/{lib,lessons,collection,retrieval,invalidation}.rs`;
  `capabilities/skills/wind-skills/src/{lib,generation,manifest,registry,resolver}.rs`;
  `capabilities/evolution/wind-evolution/src/{lib,candidates,activation,experiments,error,digest}.rs`;
  `evaluation/wind-evaluation/src/{lib,grading,regression,runner,tasks}.rs`;
  `apps/supervisor/src/{lib,promotion,rollback}.rs`;
  `tests/system/{memory_skills/gates,promotion/gates,beta_isolation/gates,wp08_schedule_recovery,wp11_unreal_cinematic}.rs`;
  `tests/architecture/*.rs`; `crates/wind-architecture-tests/src/lib.rs`; `apps/cli/src/deps.rs`;
  `runtime/wind-runtime/{Cargo.toml,src/lib.rs,tests/dependency_rules.rs}`; `.tasks/wp11_handover.md`, `.tasks/wp12_task.md`.
- **Thêm mới**: `runtime/wind-runtime/src/evolution/{mod,redaction,memory,skills,grader,rollback,loop}.rs`;
  `tests/system/wp12_evolution_memory.rs`; `.tasks/wp12_handover.md`.
- **Sửa**:
  - `runtime/wind-runtime/src/lib.rs` (+ `pub mod evolution;`);
  - `runtime/wind-runtime/Cargo.toml` (+ 4 dev-dep -> dep; + test target `wp12_evolution_memory`);
  - `runtime/wind-runtime/tests/dependency_rules.rs` (+ `wind-evaluation`, `wind-evolution`, `wind-memory`, `wind-skills`
    vào `ALLOWED_DEPENDENCIES`).
  - **Không đổi** `Cargo.lock` (các cạnh đã có sẵn dưới dạng dev-dep, `--locked` sạch).

## 5. Tests Đã Chạy Thực Tế
Môi trường: Windows 11, toolchain 1.97.1, `cargo 1.97.1`.

| Command | Kết quả | Ghi chú |
|---|---|---|
| `cargo check --workspace --locked` | PASS, 0 error | clean |
| `cargo test -p wind-runtime --test wp12_evolution_memory --locked` | **5 passed / 0 failed** | 5 kịch bản bắt buộc |
| `cargo test -p wind-runtime --lib evolution` | **18 passed / 0 failed** | unit tests của module |
| `cargo test -p wind-architecture-tests --locked` | **100% PASS** | 7 suite (file_size/module_boundaries/public_surface/…) |
| `cargo test -p wind-runtime --test dependency_rules --locked` | 2 passed | allowlist dependency chấp nhận deps mới |
| `cargo clippy -p wind-runtime --lib --locked` | 0 warning trong `evolution/` | 2 warning còn lại nằm ngoài phạm vi WP12 |
| `cargo test -p wind-runtime --locked --no-fail-fast` | tất cả target PASS, trừ `g04_e2e` | `g04_e2e::e2e_06` **fail có sẵn từ trước** |

5 kịch bản hệ thống (`tests/system/wp12_evolution_memory.rs`):
1. `test_failure_to_lesson_extraction_with_secret_redaction`
2. `test_trajectory_to_skill_candidate_generation_and_staging`
3. `test_independent_evaluation_loop_accepts_valid_candidate` (gồm cả candidate regression bị reject)
4. `test_ac22_candidate_attempting_to_modify_grader_or_stable_is_blocked`
5. `test_ac23_activation_failure_triggers_automatic_rollback_to_last_good`

## 6. Bằng Chứng & Artifact
- **Redaction**: `sk-live-12345`, `ghp_…`, `Bearer …`, `password="…"`, `cookie=` đều bị `[REDACTED]`;
  JSON của lesson đã lưu không chứa secret (`serde_json::to_string` kiểm chứng trong test 1).
- **Skill candidate**: `learned-session-42@1.0.0`, 2 required tools, permission tối thiểu `["code.apply"]`,
  `content_hash` `sha256:…` bất biến giữa hai lần sinh, `AwaitingVerification`, `active_on_host == []`.
- **AC22**: `TamperAttemptRefused` cho `evaluation/grader/oracle.json`, `ground_truth.json`,
  `evaluation/tasks/holdout/cases.json`, `release/stable/wind-host.exe`, `C:\wind\stable\wind-host.exe`;
  `GraderError::Tamper` trả về trước khi `EvaluationRunner` chạy (dùng `PanicRunner`);
  digest `sha256:grader-oracle` giữ nguyên.
- **AC23**: cả 3 loại lỗi (`Panic`, `SchemaMismatch{2,1}`, `SmokeTestFailed`) đều rollback về
  `wind-1.0.0`; `RollbackEvent.reason` chứa chi tiết lỗi; `schema_compatible == true`; activation sạch sau đó commit
  và giữ release cũ làm `last_good`.
- **Nối vòng đời WA09**: `EvaluationOutcome::as_evaluation_pass()` cấp `EvaluationPass` cho
  `CandidateBundle::mark_beta_ready` -> bundle chuyển `EVALUATING` → `BETA_READY`; `content_hash` skill dùng
  `wind_evolution::digest::sha256_hex` (không lặp lại crypto).
- **Chạy sạch**: `cargo check --workspace --locked`, 5/5 system test, 100% architecture test.

## 7. Giới Hạn / Unknown
- **AC22 boundary theo path segment**: nhận diện protected qua tên segment/prefix (`stable`, `grader`,
  `ground_truth`, `oracle`, `holdout`, `harness`, `promotion`). Một dự án đặt tên thư mục khác cần
  `GraderBoundary::protect(...)` bổ sung; đây là chủ ý để boundary fail-closed với layout chuẩn của repo.
- **Independent evaluator là in-process**: runner/grader được inject; kiểm chứng cách ly tiến trình (OS-level)
  thuộc `wind-platform::isolation` (WA09) và không lặp lại trong WP12.
- **Chưa đấu `EvolutionLoop` vào CLI/host composition root**: API crate đã sẵn sàng; wiring thật để WP14.
- **`g04_e2e::e2e_06_cancel_terminates_a_running_process` fail có sẵn**: đã ghi nhận trong
  `.tasks/wp01_execution.log:988` với cùng thông báo; không liên quan WP12 và không nằm trong tiêu chí bàn giao.
- `SkillStagingArea::record_verification` chỉ đổi trạng thái; thực thi cách ly thật vẫn là bước sau.

## 8. Chi Phí & Rollback
- **Cost delta**: 0 USD — không gọi API/model/network; chỉ logic in-process + tests deterministic.
- **Rollback**: xóa `runtime/wind-runtime/src/evolution/` và `tests/system/wp12_evolution_memory.rs`;
  revert `runtime/wind-runtime/{src/lib.rs,Cargo.toml,tests/dependency_rules.rs}`.
- **Next dependency**: WP13/WP14 dùng `EvolutionLoop`/`IndependentEvaluator`/`RollbackManager` cho promotion
  thật và support matrix; `GraderBoundary` sẵn sàng cho AC24 (coding holdout).
