# WP07 — Dây Chuyền Bài Giảng Hoàn Chỉnh (COURSE-ACCEPT-01 / Milestone M2)

## 1. Thông Tin Nhiệm Vụ & Baseline
- **Task ID**: `WP07-COURSE-PIPELINE-PILOT`
- **Baseline Git SHA**: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- **Tài liệu tham chiếu**:
  - `WindAgent_Product_Plan_eea879a_v1.md`: §3.1 (`COURSE-ACCEPT-01`), §4, §WP07 (dòng 491–506), §10 (`AC13`, `AC17`).
  - Crate `integrations/capture` (WP06): `NativeRecorder`, `FFmpegTool`, `DiskSegmentStore`, decode oracle.
  - Crate `apps/desktop` (WP04): `MissionDraft`, `DeliverableView`, `DesktopShell`.
  - Crate `capabilities/workspace` / `capabilities/skills`: Worktree cô lập và skill registry.

---

## 2. Mục Tiêu Cốt Lõi
Hiện thực hóa chức năng **COURSE-ACCEPT-01** hoàn chỉnh thành workflow người dùng có thể chạy trực tiếp từ desktop shell / host:
1. **Schema & Artifact Model**:
   - Định nghĩa cấu trúc bài giảng: `Episode`, `Chapter`, `ScriptRevision`, `CodeSnapshot` (trước/sau chapter), `ExpectedTestResult`, `DisplayStep` (reveal/type/apply code có nhịp, terminal run).
   - Quản lý đa take (`ChapterTake`): `take_id`, `chapter_id`, `revision`, `video_segment_path`, `duration_ms`, `sha256`, trạng thái duyệt (`selected_take`).
2. **5 Giai Đoạn Của Dây Chuyền Bài Giảng (Course Pipeline)**:
   - **Stage 1 (Prepare)**:
     - Tạo outline, draft script và code snapshot.
     - Chạy test thật trên worktree cô lập trước khi quay; giữ failure có chủ đích nếu kịch bản nhằm mục đích giải thích / sửa lỗi trong bài giảng.
   - **Stage 2 (Rehearsal)**:
     - Chạy trình diễn trên worktree riêng, đo thời lượng và tính toán UI readability / typing rhythm; báo bước cần sửa trước khi tiến hành quay video thật.
   - **Stage 3 (Record)**:
     - Tạo chapter marker, gắn nhịp typing/reveal vào VS Code bridge hoặc action queue, terminal thực thi lệnh thật và thu kết quả.
     - Gọi `NativeRecorder` (WP06) để sinh video segment 1080p60 thật cho từng chapter/take.
   - **Stage 4 (Retake & Multi-take - AC17)**:
     - Cho phép pause/rewrite kịch bản của một chapter chưa quay hoặc cần sửa lại.
     - Retake riêng 1 chapter thành take mới (`take_id`, `revision`) mà **KHÔNG** quay lại toàn bài.
     - Bảo toàn lịch sử các take cũ (không xóa/sửa clip cũ), cho phép chọn take (`selected_take`) để ráp nối.
   - **Stage 5 (Export Deliverable Bundle)**:
     - Xuất master MP4 bằng cách remux/concat các take được chọn qua FFmpeg (`-c copy` demuxer từ WP06).
     - Tạo bundle đầy đủ gồm: Master MP4 + Script text + Chapters manifest + Code bundle (trước/sau) + Test evidence.
     - Xác thực master MP4 bằng decode oracle ngoài (`ffprobe` + `ffmpeg -f null -`).
3. **Profile 2560x1600/60 (AC13)**:
   - Hỗ trợ cả 2 profile video chuẩn: `1920x1080@60` (16:9 tutorial) và `2560x1600@60` (16:10 display native).
   - Kiểm tra độc lập tỷ lệ khung hình, không kéo dãn sai tỷ lệ.

---

## 3. Quy Định Vị Trí Code & Kiến Trúc
- **Module đề xuất**:
  - `apps/desktop/src/course/` hoặc `apps/desktop/src/timeline.rs` hoặc `runtime/wind-runtime/src/course/`:
    - `schema.rs`: Định nghĩa `Episode`, `Chapter`, `ScriptRevision`, `ChapterTake`, `CourseManifest`, `CourseProfile`.
    - `pipeline.rs`: Điều phối 5 giai đoạn: `prepare()`, `rehearsal()`, `record_chapter()`, `retake_chapter()`, `export_deliverables()`.
    - `worktree.rs` / `runner.rs`: Điều khiển sandbox worktree và thực thi lệnh test.
- **Giới hạn kiến trúc**:
  - Không tạo orchestrator framework thứ hai ngoài mô hình task/deliverable/artifact sẵn có.
  - Tuân thủ file-size ceiling: Mỗi file `.rs` mới $\le 1000$ LOC.
  - Không đặt tên file theo blacklist (`types.rs`, `utils.rs`, `common.rs`, `helper.rs`, v.v.).
  - Không vi phạm dependency rules: giữ `cargo test -p wind-architecture-tests` sạch 100%.

---

## 4. Test Hệ Thống Bắt Buộc (`tests/system/wp07_course_pilot.rs`)
Đăng ký target test `wp07_course_pilot` trong `runtime/wind-runtime/Cargo.toml` (hoặc `apps/desktop/Cargo.toml`) bao gồm tối thiểu 5 test cases:
1. `test_course_schema_and_script_revisions`:
   - Khởi tạo Episode đầy đủ (tối thiểu 3 chapters: Intro/Setup, Coding/Feature, BugFix/Test).
   - Kiểm tra serialize/deserialize JSON, script revisions, code snapshots trước/sau.
2. `test_prepare_and_rehearsal_isolated_worktree`:
   - Chạy giai đoạn `Prepare`: verify code chạy pass (hoặc fail có chủ đích) trên temp worktree.
   - Chạy giai đoạn `Rehearsal`: tính toán pacing, đo thời lượng dự kiến và UI readability.
3. `test_record_with_chapter_markers_and_vscode_actions`:
   - Ghi hình chapter qua `NativeRecorder` hoặc FFmpeg mock/real segment 1080p60.
   - Ghi nhận chapter marker, monotonic timestamp và typing step.
4. `test_ac17_retake_single_chapter_preserves_history_and_assembles_selected_take`:
   - Thực hiện retake chapter 2 (tạo take_2 thay cho take_1).
   - Xác nhận take_1 cũ vẫn tồn tại nguyên vẹn trên đĩa/manifest.
   - Chọn take_2 cho chapter 2; export master chỉ ghép take_1 của chap 1, take_2 của chap 2, take_1 của chap 3.
5. `test_course_export_bundle_contains_all_deliverables`:
   - Kiểm tra export tạo đầy đủ master MP4, manifest JSON, script, code snapshots.
   - Giải mã master MP4 bằng external decode oracle (`ffprobe` + `ffmpeg -f null -`) exit code 0.

---

## 5. Tiêu Chí Bàn Giao
- `cargo check --workspace --locked` sạch hoàn toàn.
- `cargo test -p wind-runtime --test wp07_course_pilot --locked` đạt 5/5 PASS.
- `cargo test -p wind-architecture-tests --locked` đạt 19/19 PASS.
- Tạo biên bản bàn giao `.tasks/wp07_handover.md`.
