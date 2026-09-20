# WP10 — Handover: Blender Native Và Asset Interchange (AC20)

## 1. Định Danh
- **Task ID**: `WP10-BLENDER-NATIVE-INTERCHANGE`
- **Milestone**: `M5 — Blender native và asset interchange`
- **Baseline Git SHA**: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- **Candidate**: working tree chưa commit, dựng trên baseline (có thay đổi `Cargo.toml`/`Cargo.lock` để thêm crate mới).
- **Acceptance**: `AC20`; Product Plan §3.2 (`FILM-ACCEPT-01`), §4, §WP10 (dòng 535–549), §10.
- **Máy thực tế**: `Blender 4.5.12 LTS` tại `C:\Program Files\Blender Foundation\Blender 4.5\blender.exe`; probe headless `--version` trả `Blender 4.5.12 LTS`.

## 2. Phạm Vi & Kiến Trúc
Crate mới: `integrations/wind-integration-blender/` (đúng vị trí §3 đề xuất), công khai qua `wind_integration_blender`.

```text
discovery.rs     BlenderInstall: BLENDER_PATH -> install root -> PATH; probe --version;
                 lock 4.5.x (VersionLocked ngoài series); mock deterministic.
scripting.rs     BpyScript, BlenderScriptRunner (--background --factory-startup --python),
                 run_render (--render-output/--render-format/-f), timeout + CancelHandle
                 (kill cả process tree qua taskkill /T), parse dòng WIND_RESULT=.
pipeline.rs      Sinh chương trình bpy: import_and_normalize, inspect_blend,
                 export_blend, thumbnail_render. Preamble Python dùng chung.
scene.rs         SceneInspectionReport (objects/verts/polys/materials/textures/effects/
                 normalization/bbox), ObjectMetadata, MaterialMetadata, TextureMetadata,
                 NormalizationRecord, fingerprint(), validate_scene -> SceneValidation (AC20).
effects.rs       EffectSupportClass {Supported, BakeRequired, RecreateInUnreal, Unsupported}
                 + classify/classify_all/blocking_effects/require_supported.
operations.rs    BlendLock (khoá độc quyền theo path .blend), CheckpointStore (copy/restore),
                 OperationGuard (OperationState, rollback khi thất bại), giải phóng khoá khi Drop.
manifest.rs      BlenderAssetManifest (source, blend revisions, artifacts+sha256, inspection,
                 exchange formats, complete/defects) + is_complete() tái kiểm AC20.
tool.rs          ToolDefinition/handshake SDK: inspect(ReadOnly), normalize(ReversibleWrite,
                 Exclusive blend_file), export(IdempotentWrite key=asset_revision).
fixture.rs       FixtureBlender / FixtureScript — deterministic, không process/filesystem.
error.rs         BlenderError typed + code(); hash.rs sha256_hex/sha256_file.
```

Ràng buộc kiến trúc: mọi file `.rs` mới ≤ 497 LOC (lớn nhất `scene.rs`), không tên file
blacklist, `cargo test -p wind-architecture-tests` sạch 100%.

## 3. Hành Vi Trước → Sau
- **Trước**: chưa có tích hợp Blender; chưa có khóa version, chưa scripting headless, chưa
  scene report, chưa AC20, chưa export/effect matrix, chưa operation lock/rollback.
- **Sau**:
  1. **Khóa phiên bản & discovery**: `discover()`/`discover_with()` dò `BLENDER_PATH`, install
     root Windows, `PATH`; probe `--version` parse `Blender X.Y.Z`; chỉ 4.5.x được nhận, series
     khác trả `BLENDER_VERSION_LOCKED`. Có `BlenderInstall::mock` cho CI.
  2. **Headless**: mọi thao tác dữ liệu/render chạy `--background --factory-startup`; script
     báo dữ liệu qua một dòng `WIND_RESULT=<json>`.
  3. **Nhập & chuẩn hóa**: import GLB/OBJ/FBX; đặt unit METRIC, Z-up; `origin_set(BOUNDS)` +
     `view_layer.update()` rồi hạ đáy về `z=0` (bottom-center) hoặc tâm hình học.
  4. **Save/reopen độc lập**: lưu `.blend` revision, mở lại bằng **tiến trình Blender mới**,
     so `SceneInspectionReport::fingerprint()` (object/verts/polys/materials/textures/bbox) —
     trùng khớp chứng minh file mở lại hoàn hảo.
  5. **AC20 — không hoàn thành giả**: thiếu texture (`MISSING_TEXTURE`), mesh rỗng
     (`EMPTY_MESH`/`NO_MESH`), bounds suy biến (`DEGENERATE_BOUNDS`), sai orientation
     (`WRONG_ORIENTATION`), effect không hỗ trợ (`UNSUPPORTED_EFFECT`) là finding **Error**;
     `SceneValidation::require_valid` và `BlenderAssetManifest::is_complete()` từ chối hoàn
     thành khi còn defect. Warning (unit scale phi metric, texture path tuyệt đối) chỉ cảnh báo.
  6. **Export Unreal**: GLB (`export_apply`) và FBX (`apply_scale_options`, `path_mode=RELATIVE`,
     `embed_textures`); băm SHA-256 từng file; GLB magic `glTF`, FBX magic `Kaydara FBX Binary`;
     `BlenderAssetManifest` ghi artifacts + exchange formats.
  7. **Effect matrix**: shader nodes/compositor/geometry nodes -> `RecreateInUnreal`;
     procedural texture/particle/simulation -> `BakeRequired`; UV/normals/armature -> `Supported`;
     OpenVDB volume -> `Unsupported` (chặn).
  8. **Operation lifecycle**: `BlendLock` từ chối tác vụ thứ hai trên cùng `.blend` (kèm owner);
     `CheckpointStore` copy trước khi sửa; `OperationGuard::rollback` khôi phục checkpoint và
     giải phóng khoá; timeout và cancellation (kill process tree) tách biệt, typed.

## 4. Files Đã Đọc / Đã Thay Đổi
- **Đọc**: `WindAgent_Product_Plan_eea879a_v1.md` (§3.2/§4/§WP10/§10); `integrations/wind-integration-sdk/src/{contract,effect,adapter,receipt,lib}.rs`;
  `integrations/wind-integration-meshy/src/{lib,manifest,orchestrator,error,task,transport,download,fixture,tool,cache,request,hash}.rs`;
  `kernel/wind-kernel/src/{lib,macros,cancellation}.rs`; `apps/cli/src/deps.rs`; `tests/architecture/{file_size,module_boundaries,forbidden_imports,public_surface,ai_navigation,dependency_direction}.rs`;
  `runtime/wind-runtime/Cargo.toml`; `runtime/wind-runtime/tests/dependency_rules.rs`; `tests/system/wp09_meshy_asset.rs`; `.tasks/wp09_handover.md`, `.tasks/wp10_task.md`.
- **Thêm mới**: `integrations/wind-integration-blender/{Cargo.toml,README.md,ARCHITECTURE.md,src/*.rs}` (12 file src);
  `tests/system/wp10_blender_interchange.rs` (500 LOC); `.tasks/wp10_handover.md`.
- **Sửa**:
  - `Cargo.toml` (+ workspace member, + workspace dependency `wind-integration-blender`);
  - `Cargo.lock` (crate mới; `cargo` tự cập nhật, sau đó `--locked` sạch);
  - `runtime/wind-runtime/Cargo.toml` (+ dev-dep `wind-integration-blender`, + test target `wp10_blender_interchange`);
  - `apps/cli/src/deps.rs` (+ policy `wind-integration-blender`; + cho phép edge từ `wind-runtime`).

## 5. Tests Đã Chạy Thực Tế
Môi trường: Windows, toolchain 1.97.1, Blender 4.5.12 LTS thật.

| Command | Kết quả | Ghi chú |
|---|---|---|
| `cargo check -p wind-integration-blender` | PASS, 0 warning | |
| `cargo check --workspace --locked` | PASS, sạch | |
| `cargo test -p wind-integration-blender --locked` | **28 passed / 0 failed** | unit |
| `cargo test -p wind-runtime --test wp10_blender_interchange --locked` | **5 passed / 0 failed** | ~3.9s, chạy Blender thật |
| `cargo test -p wind-architecture-tests --locked` | **100% PASS** | 8 suite |
| `cargo clippy -p wind-integration-blender --locked --all-targets` | 0 warning | |
| `cargo test -p wind-runtime --test dependency_rules --locked` | 2 passed | |

5 kịch bản hệ thống (`tests/system/wp10_blender_interchange.rs`):
1. `test_blender_version_discovery_and_headless_probe`
2. `test_ac20_import_asset_save_reopen_and_scene_inspection`
3. `test_ac20_export_interchange_formats_glb_fbx_with_texture_integrity`
4. `test_ac20_missing_texture_or_unsupported_effect_flags_explicit_error`
5. `test_blender_operation_concurrency_lock_and_cancellation`

## 6. Bằng Chứng & Artifact
- Test 1: `[WP10] discovered Blender 4.5.12 LTS at C:\Program Files\Blender Foundation\Blender 4.5\blender.exe`; probe thủ công khớp `version`/`patch`; mock 4.4.3 -> `BLENDER_VERSION_LOCKED`.
- Test 2: import GLB -> mesh 24 verts/12 polys; bottom-center cho `min.z ≈ 0`; save `.blend` revision 1; **reopen tiến trình mới** cho `fingerprint` **bằng hệt** bản import; `validate_scene` hợp lệ.
- Test 3: `[WP10] exported GLB 1764 bytes, FBX 11916 bytes; manifest complete=true`; GLB magic `glTF`, FBX magic `Kaydara FBX Binary`; sha256/bytes khớp `sha256_file`; `verify_artifacts` OK.
- Test 4: scene thiếu texture -> `MISSING_TEXTURE` + `BLENDER_INCOMPLETE_ASSET`; `openvdb_volume` -> `UNSUPPORTED_EFFECT`; `procedural_texture` (BakeRequired) **không** chặn; manifest có defect -> `is_complete() == false`.
- Test 5: tác vụ thứ hai trên cùng `.blend` -> `BLENDER_BLEND_LOCKED { owner: "op_1" }`; rollback khôi phục `original-blend-bytes`; `[WP10] cancelled the Blender process tree in ~596ms` với `BLENDER_CANCELLED`.
- LOC mới: lớn nhất `scene.rs` 497 dòng (review band, dưới ngưỡng fail 1000); system test 500.

## 7. Giới Hạn / Unknown
- **Live acceptance = PASS_EXTERNAL** cho discovery/save/reopen/export/render vì Blender 4.5.12 có thật trên máy. Không cần credential/network.
- Khi máy **không** có Blender 4.5.x, các kịch bản process (2,3,5) tự chuyển sang nhánh `FixtureBlender` và in `[WP10][BLOCKED_EXTERNAL]`, không fail giả.
- Chưa có lệnh CLI/host wiring (đặt tool + port sẵn cho composition root đấu vào như WP09).
- Thumbnail render đã có script + `run_render` (`--render-output`/`-f`) nhưng chưa đưa vào test hệ thống (giữ thời gian gate ngắn); đã kiểm thủ công sinh PNG thật 14765 bytes.
- Effect matrix là danh sách tĩnh theo tài liệu Blender 4.5; effect lạ mặc định `Unsupported` (bảo thủ, không hứa giữ hiệu ứng).

## 8. Chi Phí & Rollback
- **Cost delta**: 0 USD — không gọi API/model/network; chỉ chạy Blender local headless.
- **Rollback**: xóa `integrations/wind-integration-blender/`, `tests/system/wp10_blender_interchange.rs`; revert các sửa `Cargo.toml`/`Cargo.lock`, `apps/cli/src/deps.rs`, `runtime/wind-runtime/Cargo.toml`.
- **Next dependency**: WP11 (Unreal) tiêu thụ `.blend` revision + export GLB/FBX + `BlenderAssetManifest` của WP10.
