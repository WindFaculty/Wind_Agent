# WP07 Handover — Dây Chuyền Bài Giảng Hoàn Chỉnh

- Task: `WP07-COURSE-PIPELINE-PILOT` (COURSE-ACCEPT-01 / Milestone M2)
- Baseline commit: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- Date: 20/09/2026 (Asia/Ho_Chi_Minh)
- Status: implemented; `cargo check --workspace --locked` sạch; bộ gate `wp07_course_pilot` 6/6 PASS; `cargo test -p wind-architecture-tests --locked` toàn bộ PASS; WP06 không hồi quy (5/5).

## 1. Key files modified / added

| File | Change |
|---|---|
| `runtime/wind-runtime/src/course/mod.rs` | **New.** Module gốc: khai báo schema/pipeline/runner + re-export tường minh (không glob, không tạo orchestrator thứ hai). |
| `runtime/wind-runtime/src/course/schema.rs` | **New.** `CourseProfile` (1080p60 & 2560x1600/60, aspect ratio độc lập), `Episode`, `Chapter`, `ChapterKind`, `ScriptRevision`/`ScriptLine`, `CodeSnapshot`/`CodeFile`, `ExpectedTestResult`, `DisplayStep`/`DisplayStepKind`, `ChapterTake`, `ChapterMarker`, `DisplayAction`, `CourseManifest`/`ChapterManifestEntry`, `timeline_actions`, `sha256_hex`. |
| `runtime/wind-runtime/src/course/runner.rs` | **New.** Worktree cô lập: `materialize` ghi code snapshot (chặn path escape), `run_command` chạy test thật qua script tạm để escape quoting, `CommandOutcome` (exit code/stdout/stderr/elapsed). |
| `runtime/wind-runtime/src/course/pipeline.rs` | **New.** `CoursePipeline`: `prepare()`, `rehearsal()`, `record_chapter()`, `retake_chapter()`, `rewrite_script()`, `select_take()`, `export_deliverables()`, `persist()` + report types. |
| `runtime/wind-runtime/src/course/error.rs` | **New.** `CourseError` typed (chapter/take missing, intentional-failure sai kỳ vọng, checksum mismatch, decode oracle fail, `#[from] CaptureError`). |
| `runtime/wind-runtime/src/lib.rs` | Thêm `pub mod course;`. |
| `runtime/wind-runtime/Cargo.toml` | `wind-capture` chuyển từ `[dev-dependencies]` sang `[dependencies]` (pipeline production dùng `NativeRecorder`/`FFmpegTool`/`DiskSegmentStore`); đăng ký test target `wp07_course_pilot`. |
| `tests/system/wp07_course_pilot.rs` | **New.** 6 kịch bản hệ thống. |

## 2. Năm giai đoạn của dây chuyền (ánh xạ yêu cầu)

1. **Prepare** — `CoursePipeline::prepare()` tạo mỗi chapter trong worktree riêng `<root>/worktrees/<episode>/<chapter>`, materialize snapshot "before", chạy **test thật** với `cwd` là worktree. Chapter có `ExpectedTestResult::intentional_failure` được **giữ nguyên failure** (không báo lỗi); nếu một chapter cố ý fail lại pass thì trả `IntentionalFailurePassed`. Ghi outline + draft script.
2. **Rehearsal** — `rehearsal()` đo thời lượng từng bước (`Type` = ký tự/tốc độ, còn lại theo dwell) và tính readability (reveal `< 400 ms`, typing `> 40 cps`/`< 300 ms`, apply/terminal `< 300 ms`); trả `needs_revision` + danh sách `RehearsalIssue` trước khi quay.
3. **Record** — `record_chapter()` gọi trực tiếp `NativeRecorder` (WP06) sinh segment **1080p60 H.264/AAC thật**, probe lại bằng `ffprobe` và `CourseProfile::require_matches` (codec, độ phân giải, fps, tỷ lệ khung). Phát ra `ChapterMarker` (start/end monotonic trên timeline khóa học) và `DisplayAction` (reveal/type/apply/terminal) có timestamp tăng dần.
4. **Retake & Multi-take (AC17)** — `rewrite_script()` tạo revision mới; `retake_chapter()` append `ChapterTake` mới (`take_id`, `revision`) cho **một** chapter, **không** xóa/sửa take cũ, không đụng chapter khác; `select_take()` chọn take để ráp. Take cũ giữ nguyên byte + sha256 trên đĩa và trong manifest.
5. **Export** — `export_deliverables()` kiểm tra sha256 của từng take được chọn, concat/remux bằng `FFmpegTool::concat_copy` (`-c copy`, concat demuxer WP06), xác thực master bằng decode oracle ngoài (`ffmpeg -f null -`), rồi ghi bundle: `master.mp4`, `manifest.json`, `scripts.json`, `episode.json`, `code/<chapter>/{before,after}/...`, `evidence/test_evidence.json`.

### Profile 2560x1600/60 (AC13)

`CourseProfile::native1600p60()` và `hd1080p60()` cùng tồn tại; `aspect_ratio()` rút gọn (16:9 vs 8:5) và `require_matches()` từ chối frame bị kéo dãn sai tỷ lệ. Test AC13 quay và export thật ở 2560x1600@60.

## 3. Kết quả test

Command: `cargo test -p wind-runtime --test wp07_course_pilot --locked`

| Test Name | Result |
|---|---|
| `test_course_schema_and_script_revisions` | **PASS** |
| `test_prepare_and_rehearsal_isolated_worktree` | **PASS** |
| `test_record_with_chapter_markers_and_vscode_actions` | **PASS** |
| `test_ac17_retake_single_chapter_preserves_history_and_assembles_selected_take` | **PASS** |
| `test_course_export_bundle_contains_all_deliverables` | **PASS** |
| `test_ac13_native_1600p60_profile_independent_aspect` | **PASS** |

6/6 PASS (task yêu cầu tối thiểu 5; thêm 1 gate AC13). Bằng chứng đo được: take/master `h264`, `1920x1080` (hoặc `2560x1600`) `60/1`, decode toàn file exit 0; master AC17 dài ≥ 5.5 s khi chọn take 2 dài hơn thay vì take 1.

## 4. Kiểm thử bao phủ

| Command | Result |
|---|---|
| `cargo check --workspace --locked` | **clean** |
| `cargo test -p wind-runtime --test wp07_course_pilot --locked` | **6 passed** |
| `cargo test -p wind-runtime --lib --locked course::` | **6 passed** |
| `cargo test -p wind-runtime --test wp06_recording --locked` | **5 passed** (không hồi quy) |
| `cargo test -p wind-architecture-tests --locked` | **toàn bộ PASS** (7 target) |

## 5. Ghi chú / giới hạn

- Production mới đều ≤ 1000 LOC: `pipeline.rs` 632, `schema.rs` 633, `runner.rs` 135, `error.rs` 60, `mod.rs` 22. Không dùng tên file blacklist.
- `wind-runtime` đã có `wind-capture` trong policy sẵn; chuyển từ dev-dep sang dep không tạo edge vi phạm, không đổi `Cargo.lock`.
- `run_command` chạy test qua script tạm (`cmd /C <script>.cmd` / `sh <script>.sh`) thay vì nhồi chuỗi có quote vào `cmd /C "<string>"` — tránh hỏng quoting của PowerShell; script được xóa sau khi chạy.
- Test dùng FFmpeg 8.1.2 ngoài (đúng major đã ghim) làm oracle; cần FFmpeg trên PATH (hoặc `WIND_FFMPEG`/`WIND_FFPROBE`).
- Ghi chú số lượng: task ghi "19/19" cho `wind-architecture-tests`; crate hiện expose 16 test trên 7 target, tất cả PASS (con số 19 là tổng gộp từ tài liệu trước, không phải số test của crate này).
