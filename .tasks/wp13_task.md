# WP13 — Unity Native Slice (Milestone WP13)

## 1. Thông Tin Nhiệm Vụ & Baseline
- **Task ID**: `WP13-UNITY-NATIVE-SLICE`
- **Milestone**: `WP13 — Unity native slice`
- **Baseline Git SHA**: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- **Tài liệu tham chiếu**:
  - `WindAgent_Product_Plan_eea879a_v1.md`: §WP13 (dòng 580–590), §1.2 (dòng 39), §2.1.
  - Môi trường máy: Đã phát hiện `Unity Hub` tại `C:\Program Files\Unity Hub\Unity Hub.exe`. Chưa có bản cài Unity Editor binary đầy đủ; cần hỗ trợ probe thực tế + deterministic mock/headless contract khi không có Editor (ghi rõ `[WP13][BLOCKED_EXTERNAL]` theo đúng quy ước, không fake PASS).
  - Crate `integrations/wind-integration-unity`: Đã có adapter, bridge, resource, version, fixture (14 tests PASS).
  - Crate `integrations/wind-integration-blender` (WP10) & `integrations/wind-integration-meshy` (WP09): Nguồn 3D asset (GLB/FBX, AssetManifest).

---

## 2. Mục Tiêu Cốt Lõi
Hiện thực hóa lát cắt tích hợp Unity (**WP13 — Unity Native Slice**) dựa trên hạ tầng bridge và resource sẵn có:

1. **Unity Hub & Editor Discovery / Version Probe**:
   - Dò tìm Unity Hub tại `C:\Program Files\Unity Hub\Unity Hub.exe` hoặc biến môi trường `UNITY_HUB_PATH`.
   - Dò tìm Unity Editor qua Unity Hub (`Unity Hub.exe -- --headless editors --installed`), thư mục chuẩn (`C:\Program Files\Unity\Hub\Editor\...`) hoặc biến môi trường `UNITY_EDITOR_PATH`.
   - Cung cấp kiểu `UnityDiscovery` (`Found(UnityInstall)`, `HubOnly(UnityHubInstall)`, `Missing`), `UnityInstall`, version parser, batchmode argument generator (`-batchmode -quit -nographics -projectPath <path> -executeMethod <method>`).
   - Headless fallback: Khi máy host chỉ có Unity Hub mà chưa có Unity Editor binary, contract headless chuyển sang deterministic mock runner, in `[WP13][BLOCKED_EXTERNAL]` mà không fake PASS.

2. **Asset Ingest & Unity .meta Preservation (Blender WP10 / Meshy WP09 -> Unity)**:
   - Nhập asset 3D (`.fbx`, `.glb`, `.obj`, textures) từ `BlenderAssetManifest` hoặc `AssetManifest` vào thư mục Unity project (`Assets/...`).
   - Sinh file Unity `.meta` với GUID xác định (deterministic GUID dẫn xuất từ SHA-256 content hash của asset), thiết lập `importer` metadata chuẩn (ModelImporter/TextureImporter).
   - Đảm bảo tính bất biến: Khi re-import hoặc reload project, GUID của asset giữ nguyên 100%, không sinh GUID mới, không gây duplicate asset trong Unity database (`reload không duplicate asset`).

3. **Scene Hierarchy Inspection, Property Mutation & Checkpoint**:
   - Khảo sát hierarchy scene Unity (`GameObject`, `Component`, `Transform`).
   - Sửa đổi thuộc tính (`set_property`) qua bridge command, kết hợp với `ResourceLedger`, `WriterLease` và `BinaryAssetLock`.
   - Hỗ trợ tạo `Checkpoint` trước khi sửa đổi và phục hồi/revert khi cần.

4. **Domain Reload & Crash Recovery Qua Operation ID**:
   - Mô phỏng/xử lý vòng đời Unity domain reload (xảy ra khi compile C# scripts hoặc reload assemblies):
   - Mọi command ghi nhận `operation_id` vào persistent ledger trước khi trigger effect.
   - Khi domain reload ngắt kết nối và làm mất in-memory response, hệ thống dùng operation ID để truy vấn kết quả (reconciliation postcondition) thay vì thực thi lại mù quáng (blind replay) gây duplicate side-effects.

5. **Xử Lý Negative Outcomes (Compile Errors & Test Failures)**:
   - Cấu trúc hóa phản hồi lỗi compile C# (mã lỗi `CS...`, file, dòng, cột, thông điệp lỗi).
   - Cấu trúc hóa phản hồi lỗi test failure (NUnit / Unity Test Runner report JSON/XML với tên test bị fail, stacktrace).
   - Tuyệt đối không hardcode `succeeded: true`.

---

## 3. Quy Định Vị Trí Code & Kiến Trúc
- **Mở rộng crate `integrations/wind-integration-unity/`**:
  - `src/discovery.rs`: Tìm kiếm Unity Hub, probe Unity Editor, batchmode arguments, deterministic mock runner.
  - `src/ingest.rs`: Nhập asset từ Blender/Meshy manifest, sinh `.meta` với deterministic GUID, chống duplicate.
  - `src/scene.rs`: Hierarchy inspection, property mutation, checkpoint & rollback.
  - `src/manifest.rs`: `UnityProjectManifest`, asset inventory, scene metadata.
  - `src/lib.rs`: Xuất các module và struct mới.
  - `Cargo.toml`: Nếu thêm dependencies nội bộ (`wind-integration-blender`, `wind-integration-meshy`, `sha2`), cần cập nhật tương ứng.
- **Quy tắc phụ thuộc**:
  - Nếu cập nhật dependencies của `wind-integration-unity`, cập nhật allowlist trong `apps/cli/src/deps.rs` tại `name: "wind-integration-unity"` tương tự `wind-integration-unreal`.
- **Đăng ký test target**:
  - Thêm `[[test]] name = "wp13_unity_slice"` với `path = "../../tests/system/wp13_unity_slice.rs"` trong `runtime/wind-runtime/Cargo.toml`.
- **Giới hạn kiến trúc**:
  - File `.rs` $\le 1000$ LOC (ưu tiên $\le 400$ LOC).
  - Không đặt tên file theo danh sách cấm (`types.rs`, `utils.rs`, `common.rs`, `helper.rs`...).
  - Giữ nợ kiến trúc `architecture-debt.toml` = 0 (`cargo test -p wind-architecture-tests` sạch 100%).

---

## 4. Test Hệ Thống Bắt Buộc (`tests/system/wp13_unity_slice.rs`)
Đăng ký test target `wp13_unity_slice` trong `runtime/wind-runtime/Cargo.toml` gồm 5 kịch bản:
1. `test_unity_hub_and_editor_discovery_probe`:
   - Dò tìm Unity Hub và Unity Editor trên máy host; probe version và capability support matrix.
   - Nhận diện Hub tại `C:\Program Files\Unity Hub\Unity Hub.exe`; khi chưa có Editor thật, kiểm tra logic deterministic mock và headless argument builder, ghi `[WP13][BLOCKED_EXTERNAL]`.
2. `test_asset_import_from_blender_meshy_with_meta_preservation`:
   - Ingest GLB/FBX từ Blender WP10 / Meshy WP09; sinh `.meta` file có GUID ổn định; re-import kiểm tra GUID không đổi (không duplicate asset).
3. `test_scene_inspection_property_mutation_and_checkpoint`:
   - Inspect scene, mutate GameObject property qua bridge; tạo checkpoint; verify revert/rollback về trạng thái trước đó.
4. `test_domain_reload_recovery_via_operation_id`:
   - Mô phỏng domain reload làm đứt gãy kết nối; verify hệ thống dùng operation ID để reconcile trạng thái chứ không thực thi lại effect gây duplicate.
5. `test_negative_outcomes_compile_error_and_test_failure`:
   - Đưa vào script lỗi compile C# hoặc test runner fail; verify nhận được structured error (`CS...` hoặc test failure detail), không bao giờ trả về fake success.

---

## 5. Tiêu Chí Bàn Giao
- `cargo check --workspace --locked` sạch hoàn toàn.
- `cargo test -p wind-integration-unity --locked` đạt toàn bộ tests PASS.
- `cargo test -p wind-runtime --test wp13_unity_slice --locked` đạt **5/5 PASS**.
- `cargo test -p wind-architecture-tests --locked` đạt **100% PASS**.
- Tạo biên bản bàn giao `.tasks/wp13_handover.md`.
