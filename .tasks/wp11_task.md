# WP11 — Unreal Cinematic Và FILM Pipeline (FILM-ACCEPT-01 / Milestone M4)

## 1. Thông Tin Nhiệm Vụ & Baseline
- **Task ID**: `WP11-UNREAL-CINEMATIC-PIPELINE`
- **Milestone**: `M4 — Unreal cinematic và FILM pipeline`
- **Baseline Git SHA**: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- **Tài liệu tham chiếu**:
  - `WindAgent_Product_Plan_eea879a_v1.md`: §3.2 (`FILM-ACCEPT-01`), §4, §WP11 (dòng 550–568), §10 (`AC21`).
  - Môi trường máy: Đã phát hiện `Unreal Engine 5.8` tại `C:\Program Files\Epic Games\UE_5.8` (`UnrealEditor-Cmd.exe`).
  - Crate `integrations/wind-integration-unreal`: Đã có adapter, bridge, resource, version, fixture.
  - Crate `integrations/wind-integration-blender` (WP10): `BlenderAssetManifest`, GLB/FBX export.
  - Crate `integrations/wind-integration-meshy` (WP09): `AssetManifest`.
  - Crate `integrations/capture` (WP06): FFmpeg concat demuxer & decode oracle.

---

## 2. Mục Tiêu Cốt Lõi
Hiện thực hóa dây chuyền sản xuất phim ngắn **FILM-ACCEPT-01** hoàn chỉnh:
1. **Khóa Phiên Bản Engine & Headless Probe**:
   - Dò tìm và khóa phiên bản Unreal Engine (`C:\Program Files\Epic Games\UE_5.8` hoặc biến môi trường `UNREAL_ENGINE_PATH`), lock version `5.8.x`.
   - Hỗ trợ headless command-line execution qua `UnrealEditor-Cmd.exe` hoặc deterministic mock/fixture khi kiểm thử.
2. **Asset Ingest Từ Blender WP10 & Meshy WP09**:
   - Tiếp nhận asset từ `BlenderAssetManifest` (GLB/FBX): mesh, textures, materials.
   - Chuẩn hóa cấu trúc thư mục project Unreal: `/Game/Cinematics/Shots/<shot_id>/...`.
   - Kiểm tra tính toàn vẹn asset (không thiếu texture, không mất material).
3. **Level Sequence Ghim Revision**:
   - Cấu trúc `LevelSequenceRevision`: camera cuts, focal length, transform tracks, lighting presets, audio/dialogue tracks.
   - Ghim phiên bản sequence; sửa đổi kịch bản tạo revision mới.
4. **Movie Render Queue (MRQ) & Render Từng Shot**:
   - Xuất frame sequence (PNG/EXR) và master MP4 1080p60 thật (remux bằng FFmpeg concat demuxer).
   - **Per-shot render**: Khi sửa 1 shot hoặc thay 1 asset, **chỉ render lại duy nhất shot bị ảnh hưởng**. Timeline tổng hợp/remux lại master từ frame sequences hoặc clips đã render trước đó, tuyệt đối không render lại toàn bộ timeline từ đầu.
5. **Phục Hồi Sau Crash Render (AC21)**:
   - Khi tiến trình render bị crash hoặc restart giữa chừng:
     - Khôi phục và tiếp tục render đúng dải frame còn thiếu (`missing_frame_range`).
     - **Tuyệt đối không** tạo lại (recreate) asset Meshy trả phí hay rebuild lại file Blender không liên quan.
6. **Scene Manifest Hoàn Chỉnh**:
   - `UnrealSceneManifest`: Brief digest, Meshy asset IDs, Blender file hashes, Unreal asset paths, sequence revision, danh sách shot (frames, cameras, duration), render settings, master MP4 SHA-256 hash.

---

## 3. Quy Định Vị Trí Code & Kiến Trúc
- **Mở rộng crate**: `integrations/wind-integration-unreal/`:
  - `discovery.rs`: Tìm kiếm engine 5.8, validate `UnrealEditor-Cmd.exe`, fallback fixture.
  - `ingest.rs`: Nhập asset từ Blender WP10 manifest, map vật liệu và textures.
  - `sequence.rs`: Định nghĩa `ShotDefinition`, `CameraCut`, `LevelSequenceRevision`.
  - `render.rs`: MRQ runner / sequence frame exporter, resume missing frame range.
  - `timeline.rs`: Quản lý danh sách shots, per-shot dirty tracking, remux master MP4 qua FFmpeg.
  - `manifest.rs`: `UnrealSceneManifest`, sha256 checksums, provenance link tới Meshy/Blender.
- **Giới hạn kiến trúc**:
  - File `.rs` mới $\le 1000$ LOC (ưu tiên $\le 400$ LOC theo healthy band).
  - Không đặt tên file theo danh sách cấm (`types.rs`, `utils.rs`, `common.rs`, `helper.rs`, v.v.).
  - Giữ nợ kiến trúc = 0 (`cargo test -p wind-architecture-tests` sạch 100%).

---

## 4. Test Hệ Thống Bắt Buộc (`tests/system/wp11_unreal_cinematic.rs`)
Đăng ký test target `wp11_unreal_cinematic` trong `runtime/wind-runtime/Cargo.toml` (hoặc crate tương ứng) gồm 5 kịch bản:
1. `test_unreal_engine_discovery_and_headless_probe`:
   - Xác định đường dẫn Unreal Engine 5.8 trên máy, probe version string hợp lệ, kiểm tra cơ chế headless fallback.
2. `test_asset_ingest_from_blender_manifest`:
   - Ingest asset từ `BlenderAssetManifest` của WP10 vào Unreal project struct, kiểm tra map textures/materials đầy đủ.
3. `test_level_sequence_revision_and_shot_definitions`:
   - Khởi tạo sequence gồm tối thiểu 3 shots với camera cuts, focal length, duration.
   - Xác thực serialization/deserialization JSON và tính bất biến của sequence revision.
4. `test_ac21_crash_render_resumes_missing_frame_range_without_recreating_assets`:
   - Giả lập crash ở frame 35 trên tổng 60 frames của shot 2.
   - Khi restart: hệ thống nhận diện frames 1–34 đã tồn tại, resume render chính xác từ frame 35 đến 60; verify số lần tạo asset Meshy/Blender = 0.
5. `test_ac21_per_shot_dirty_rebuild_and_master_export`:
   - Thay đổi asset ở shot 2 -> đánh dấu chỉ shot 2 dirty.
   - Tiến hành render: shot 1 và shot 3 được tái sử dụng frame cache; chỉ shot 2 render lại.
   - Remux thành công master MP4 hoàn chỉnh (khớp tổng thời lượng 3 shots) và xác thực qua decode oracle ngoài (`ffmpeg -f null -`).

---

## 5. Tiêu Chí Bàn Giao
- `cargo check --workspace --locked` sạch hoàn toàn.
- `cargo test -p wind-runtime --test wp11_unreal_cinematic --locked` đạt 5/5 PASS.
- `cargo test -p wind-architecture-tests --locked` đạt 100% PASS.
- Tạo biên bản bàn giao `.tasks/wp11_handover.md`.
