# WP10 — Blender Native Và Asset Interchange (AC20)

## 1. Thông Tin Nhiệm Vụ & Baseline
- **Task ID**: `WP10-BLENDER-NATIVE-INTERCHANGE`
- **Baseline Git SHA**: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- **Tài liệu tham chiếu**:
  - `WindAgent_Product_Plan_eea879a_v1.md`: §3.2 (`FILM-ACCEPT-01`), §4, §WP10 (dòng 535–549), §10 (`AC20`).
  - Máy thực tế: Đã phát hiện `Blender 4.5.12 LTS` tại `C:\Program Files\Blender Foundation\Blender 4.5\blender.exe`.
  - Crate `integrations/wind-integration-meshy` (WP09): `AssetManifest`, asset files GLB/textures.
  - Crate `integrations/wind-integration-sdk`: Process launcher, watchdog, receipt.

---

## 2. Mục Tiêu Cốt Lõi
Chỉnh sửa được asset 3D thật bằng Blender native và xuất đúng dữ liệu Unreal Engine cần:
1. **Khóa Phiên Bản & Headless Probe**:
   - Tự động phát hiện Blender trên máy (`C:\Program Files\Blender Foundation\Blender 4.5\blender.exe`, `PATH`, hoặc biến môi trường `BLENDER_PATH`), lock version 4.5.x.
   - Hỗ trợ chế độ headless (`--background`) cho toàn bộ thao tác dữ liệu/scripting/export và render thumbnail.
2. **Import, Chuẩn Hóa & Báo Cáo Scene (AC20)**:
   - Import asset 3D (GLB/OBJ/FBX từ WP09 hoặc fixture local).
   - Chuẩn hóa scale (đơn vị mét), orientation (Z-up), đặt origin chuẩn (geometry/bottom-center).
   - Kiểm tra lưới (mesh), vật liệu (materials), đường dẫn texture (relative path).
   - **AC20**: Nếu asset thiếu texture hoặc cấu trúc mesh/rig bị lỗi: báo lỗi/cảnh báo rõ ràng, tuyệt đối không báo hoàn thành giả dối.
3. **Save `.blend`, Reopen Độc Lập & Scene Inspection JSON**:
   - Lưu scene vào file `.blend` revision mới (vd: `<name>_v1.blend`).
   - Reopen file `.blend` độc lập qua tiến trình mới để xác minh file có thể mở lại hoàn hảo.
   - Trích xuất `SceneInspectionReport` dạng JSON: danh sách objects, vertex/poly count, materials, kích thước bounding box XYZ.
   - Render ảnh thumbnail kiểm chứng qua Blender headless thật (`--render-output`).
4. **Export Sang Định Dạng Unreal Cần (GLB/FBX/Alembic)**:
   - Xuất file sang GLB/FBX chuẩn hóa cho Unreal Engine (giữ UV, normals, textures).
   - Lập bảng phân loại hiệu ứng (`EffectSupportClass`): `Supported`, `BakeRequired`, `RecreateInUnreal`, `Unsupported`.
5. **Operation Lifecycle, Lock & Rollback**:
   - Quản lý `OperationId`, process exit code/timeout/logging.
   - File lock theo từng asset: cấm ghi đồng thời vào cùng một file `.blend`.
   - Lưu checkpoint trước khi sửa, rollback về checkpoint nếu thao tác script thất bại.

---

## 3. Quy Định Vị Trí Code & Kiến Trúc
- **Crate đề xuất**: `integrations/wind-integration-blender/` (thêm vào workspace members trong `Cargo.toml` và `apps/cli/src/deps.rs`):
  - `discovery.rs`: Định vị executable Blender, kiểm tra version 4.5.x, hỗ trợ mock fallback nếu máy không có Blender.
  - `scripting.rs`: Sinh và điều phối Python scripts (`bpy`) chạy qua `blender --background --python`.
  - `scene.rs`: Struct `SceneInspectionReport`, `ObjectMetadata`, `MaterialMetadata`, validation scale/origin.
  - `effects.rs`: Bảng phân loại hiệu ứng `EffectSupportClass` (AC20).
  - `operations.rs`: Vòng đời operation, file lock per-blend, process timeout và cancellation.
  - `manifest.rs`: `BlenderAssetManifest` (source asset, blend revision, export GLB/FBX, inspection JSON, thumbnail).
- **Giới hạn kiến trúc**:
  - File `.rs` mới $\le 1000$ LOC.
  - Không đặt tên file theo blacklist (`types.rs`, `utils.rs`, `common.rs`, `helper.rs`, v.v.).
  - Giữ nợ kiến trúc = 0 (`cargo test -p wind-architecture-tests` sạch 100%).

---

## 4. Test Hệ Thống Bắt Buộc (`tests/system/wp10_blender_interchange.rs`)
Đăng ký test target `wp10_blender_interchange` trong `runtime/wind-runtime/Cargo.toml` (hoặc crate tương ứng) gồm 5 kịch bản:
1. `test_blender_version_discovery_and_headless_probe`:
   - Xác định đường dẫn Blender 4.5 trên máy thật, chạy probe headless lấy version string `Blender 4.5.x`.
2. `test_ac20_import_asset_save_reopen_and_scene_inspection`:
   - Import file GLB/cube mẫu, chuẩn hóa scale/origin.
   - Save file `.blend` revision 1, sau đó spawn tiến trình Blender mới reopen độc lập và đọc ra scene inspection JSON khớp với số object/polygon.
3. `test_ac20_export_interchange_formats_glb_fbx_with_texture_integrity`:
   - Thực hiện export từ `.blend` sang định dạng GLB/FBX.
   - Kiểm tra file xuất ra tồn tại, kích thước hợp lệ, tính băm SHA-256 và sinh `BlenderAssetManifest`.
4. `test_ac20_missing_texture_or_unsupported_effect_flags_explicit_error`:
   - Kiểm tra trường hợp asset tham chiếu texture không tồn tại hoặc sử dụng modifier không hỗ trợ.
   - Hệ thống phát hiện và gắn cờ cảnh báo/lỗi tường minh, từ chối đánh dấu hoàn thành khi có lỗi nghiêm trọng.
5. `test_blender_operation_concurrency_lock_and_cancellation`:
   - Kiểm tra khóa tệp: hai tác vụ đồng thời trên cùng một file `.blend` bị từ chối/xếp hàng.
   - Kiểm tra timeout / cancellation: tiến trình Blender bị hủy dọn dẹp sạch tài nguyên tiến trình con.

---

## 5. Tiêu Chí Bàn Giao
- `cargo check --workspace --locked` sạch hoàn toàn.
- `cargo test -p wind-runtime --test wp10_blender_interchange --locked` (hoặc crate tương ứng) đạt 5/5 PASS.
- `cargo test -p wind-architecture-tests --locked` đạt 100% PASS.
- Tạo biên bản bàn giao `.tasks/wp10_handover.md`.
