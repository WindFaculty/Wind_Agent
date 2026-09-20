# WP13 — Handover: Unity Native Slice (Milestone WP13)

## 1. Định Danh
- **Task ID**: `WP13-UNITY-NATIVE-SLICE`
- **Milestone**: `WP13 — Unity native slice`
- **Baseline Git SHA**: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- **Candidate**: working tree chưa commit, dựng trên baseline (kế thừa các thay đổi WP01–WP12 chưa commit).
- **Tài liệu tham chiếu**: `WindAgent_Product_Plan_eea879a_v1.md` §WP13 (dòng 580–590), §1.2 (dòng 39), §2.1;
  `.tasks/wp13_task.md`.
- **Vị trí**: `integrations/wind-integration-unity/src/{discovery,ingest,scene,manifest,diagnostics}.rs`
  (đúng module đề xuất trong task §3) + test hệ thống `tests/system/wp13_unity_slice.rs`.

## 2. Phạm Vi & Kiến Trúc
Mở rộng crate `wind-integration-unity` (WA07 bridge sẵn có) thành lát cắt native slice:

```text
discovery.rs   UNITY_HUB_PATH_ENV/UNITY_EDITOR_PATH_ENV; UnityHubInstall (well-known
               C:\Program Files\Unity Hub\Unity Hub.exe + --headless editors --installed
               có timeout 5s); UnityInstall (quét C:\Program Files\Unity\Hub\Editor\<ver>\Editor\Unity.exe);
               UnityVersion parser (2021.3.42f1 -> major/minor/patch/stream/build);
               require_minimum() (>= 2021.3, nếu không -> UNITY_VERSION_LOCKED);
               engine_version()/support() -> SupportMatrix; batchmode_command()
               (-batchmode -quit -nographics -projectPath <p> -executeMethod <m> -logFile -);
               UnityDiscovery { Found, HubOnly, Missing }; UnityHeadlessRunner trait
               + ProcessUnityRunner (timeout) + FixtureUnityRunner (deterministic, WIND_RESULT=).
ingest.rs      sha256_hex/guid_from_content_hash/guid_for_bytes; UnityImporterKind
               (Model/Texture/Audio/Default) + importer_for_extension; UnityMetaFile
               render/parse (fileFormatVersion, guid 32-hex, <Importer>: block);
               place_asset (ghi file + .meta; giữ nguyên GUID cũ nếu .meta đã tồn tại);
               ingest_from_blender (export glb/fbx/obj + textures resolved_path);
               ingest_from_meshy (Model/Texture/Thumbnail); UnityAssetIngest::require_complete.
manifest.rs    UnityAssetEntry/UnitySceneEntry; UnityProjectManifest (schema_version,
               project_name, unity_version, assets, scenes); upsert_assets() chống trùng
               theo GUID/path; duplicate_guids/has_duplicates/verify_unique -> UNITY_META_CONFLICT;
               to_json/from_json.
scene.rs       TransformValue/UnityComponent/SceneNode/UnityScene (roots+nodes+revision);
               inspect() -> SceneHierarchy; set_property() -> PropertyChange {previous,...};
               SceneEditor: writer lease (ResourceLedger), checkpoint() snapshot +
               Checkpoint, set_property() ensure_fresh + record_revision, rollback(),
               lock_scene_asset()/release_scene_asset() (BinaryAssetLock).
diagnostics.rs DiagnosticSeverity/CompileDiagnostic; parse_compile_output (CS#### + file/line/col);
               TestFailure/TestRunReport; parse_test_runner_json; parse_nunit_xml;
               UnityOperationOutcome { Succeeded, CompileFailed, TestsFailed, Blocked };
               classify_unity_run(exit_code, stdout, stderr) — succeeded() chỉ true khi pass thật.
```

Nối vào WA07: `SceneEditor` dùng trực tiếp `ResourceLedger`/`WriterLease`/`BinaryAssetLock`/`Checkpoint`
(`resource.rs`); domain-reload reconciliation dùng `UnityAdapter`/`FixtureUnityBridge` sẵn có (`adapter.rs`,
`fixture.rs`). `diagnostics.rs` không hardcode `succeeded: true`.

Ràng buộc kiến trúc: mọi file mới < 700 LOC (lớn nhất `discovery.rs` 689; `ingest.rs` 398,
`diagnostics.rs` 381, `scene.rs` 373, `manifest.rs` 186); không tên file blacklist;
`architecture-debt.toml` giữ rỗng; `cargo test -p wind-architecture-tests --locked` sạch 100%.

## 3. Hành Vi Trước → Sau
- **Trước**: crate Unity chỉ có bridge/resource/version/fixture/adapter (14 tests); chưa dò Hub/Editor thật,
  chưa có batchmode contract, chưa ingest asset 3D, chưa sinh `.meta` GUID, chưa có scene mutation/checkpoint
  domain, chưa parse lỗi compile/test.
- **Sau**:
  1. **Discovery/probe**: nhận diện Hub tại `C:\Program Files\Unity Hub\Unity Hub.exe`; quét Editor trong
     `C:\Program Files\Unity\Hub\Editor`; parse version `2021.3.42f1`; loại `< 2021.3` bằng `UNITY_VERSION_LOCKED`;
     sinh đúng batchmode arg vector; `FixtureUnityRunner` deterministic khi không có Editor → in `[WP13][BLOCKED_EXTERNAL]`.
  2. **Ingest + .meta bất biến**: GUID 32-hex = 16 byte đầu của SHA-256 content hash; ghi `.meta` chuẩn
     (ModelImporter/TextureImporter/…); re-import giữ nguyên GUID 100% (`preserved = true`), inventory
     `upsert_assets` thêm 0 dòng → không duplicate asset.
  3. **Scene mutation/checkpoint**: inspect hierarchy; `set_property` qua writer lease + `ensure_fresh`;
     `checkpoint()` chụp snapshot; `rollback()` khôi phục đúng state + revision; `lock_scene_asset` dùng `BinaryAssetLock`.
  4. **Domain reload recovery**: `FixtureUnityBridge::with_domain_reload_after_effect` làm mất response sau khi
     effect commit; adapter trả `Reconcile`; `reconcile(operation_id)` trả `Applied` mà **không** thực thi lại
     (`apply_count` giữ = 1).
  5. **Negative outcomes**: output `error CS1002` → `CompileDiagnostic {code,file,line,column,message}` +
     `CompileFailed`; NUnit XML/JSON fail → `TestFailure {test_name,message,stack_trace}` + `TestsFailed`;
     chỉ run sạch mới `Succeeded`.

## 4. Files Đã Đọc / Đã Thay Đổi
- **Đọc**: `.tasks/wp13_task.md`; `integrations/wind-integration-unity/src/{lib,adapter,bridge,resource,version,fixture,error}.rs`;
  `integrations/wind-integration-unreal/src/{discovery,ingest,error,lib}.rs` (mẫu WP11);
  `integrations/wind-integration-blender/src/{manifest,scene,hash,discovery,lib}.rs`;
  `integrations/wind-integration-meshy/src/{manifest,lib}.rs`; `tests/system/wp11_unreal_cinematic.rs`;
  `tests/architecture/*.rs`; `apps/cli/src/deps.rs`; `runtime/wind-runtime/Cargo.toml`; `Cargo.toml`.
- **Thêm mới**:
  - `integrations/wind-integration-unity/src/discovery.rs`
  - `integrations/wind-integration-unity/src/ingest.rs`
  - `integrations/wind-integration-unity/src/manifest.rs`
  - `integrations/wind-integration-unity/src/scene.rs`
  - `integrations/wind-integration-unity/src/diagnostics.rs`
  - `tests/system/wp13_unity_slice.rs`
  - `.tasks/wp13_handover.md`
- **Sửa**:
  - `integrations/wind-integration-unity/src/error.rs` (+ variant WP13 + `code()`);
  - `integrations/wind-integration-unity/src/lib.rs` (+ 5 module + re-export tường minh);
  - `integrations/wind-integration-unity/Cargo.toml` (+ `wind-integration-blender`, `wind-integration-meshy`,
    `sha2`; dev-dep `tempfile`);
  - `integrations/wind-integration-unity/{README.md,compatibility.md}` (tài liệu WP13);
  - `apps/cli/src/deps.rs` (allowlist `wind-integration-unity` + blender/meshy);
  - `runtime/wind-runtime/Cargo.toml` (+ test target `wp13_unity_slice`);
  - `Cargo.lock` (+ cạnh phụ thuộc mới của `wind-integration-unity`, cập nhật bởi cargo).

## 5. Tests Đã Chạy Thực Tế
Môi trường: Windows 11, toolchain `cargo 1.97.1`.

| Command | Kết quả | Ghi chú |
|---|---|---|
| `cargo check --workspace --locked` | PASS, 0 error | clean |
| `cargo test -p wind-integration-unity --locked` | **33 passed / 0 failed** | gồm 33 unit test (19 mới của WP13) |
| `cargo test -p wind-runtime --test wp13_unity_slice --locked` | **5 passed / 0 failed** | 5 kịch bản bắt buộc |
| `cargo test -p wind-architecture-tests --locked` | **100% PASS** | file_size/module_boundaries/public_surface/forbidden_imports/… |
| `cargo clippy -p wind-integration-unity --all-targets --locked` | 0 warning | lint sạch |

5 kịch bản hệ thống (`tests/system/wp13_unity_slice.rs`):
1. `test_unity_hub_and_editor_discovery_probe`
2. `test_asset_import_from_blender_meshy_with_meta_preservation`
3. `test_scene_inspection_property_mutation_and_checkpoint`
4. `test_domain_reload_recovery_via_operation_id`
5. `test_negative_outcomes_compile_error_and_test_failure`

## 6. Bằng Chứng & Artifact
- **Host probe**: `[WP13][BLOCKED_EXTERNAL] Unity Hub found at C:\Program Files\Unity Hub\Unity Hub.exe but no
  supported Editor binary is installed` (đúng thực tế máy: có Hub, chưa cài Editor binary). Discovery trả
  `UnityDiscovery::HubOnly`; contract vẫn được kiểm bằng mock (`UnityInstall::mock_supported()`), không fake PASS.
- **Version/batchmode**: `UnityVersion::parse("2021.3.42f1") -> (2021,3,42)`; `"2020.3.10f1"` bị
  `UNITY_VERSION_LOCKED`; batchmode chứa đủ `-batchmode -quit -nographics -projectPath <p> -executeMethod <m>`.
- **GUID bất biến**: model `Assets/WindImported/Models/hero.glb` có `guid == guid_from_content_hash(sha256)`,
  `.meta` parse lại khớp; re-import tất cả `preserved == true`, GUID không đổi, `upsert_assets` thêm `0`,
  `verify_unique()` OK. Meshy thêm 2 asset, inventory còn 4, không trùng GUID.
- **Scene**: hierarchy 2 node; `set_property` Player.HealthBehaviour.health `100 -> 75`, revision `1 -> 2`;
  `rollback` về `100`, revision `1`; rollback id sai -> `UNITY_SCENE`.
- **Domain reload**: `AdapterOutcome::Reconcile`, `apply_count == 1`, `scene_property(...,"health") == "75"`;
  `reconcile("op_wp13_set_health")` -> `Completed` payload `reconciled == true`; `apply_count` vẫn `1`
  (không blind replay); id chưa commit -> error.
- **Negative**: `CS1002` tại `Assets/Scripts/Player.cs(12,34)` + `CS0219` warning; `CompileFailed`, `succeeded()==false`;
  JSON `testFailCount=1` -> `TestFailure` tên `WindAgent.Tests.PlayerTests.HealthClamps`, `TestsFailed`;
  run sạch `testFailCount=0` mới `Succeeded`.

## 7. Giới Hạn / Unknown
- **Chưa có Unity Editor binary trên máy host**: toàn bộ batchmode thật (`Unity.exe -batchmode`) chưa chạy;
  contract được kiểm trên mock + argument builder + parser output thật. Đây là `[WP13][BLOCKED_EXTERNAL]` đúng quy ước.
- **Hub query có timeout 5s**: `Unity Hub.exe -- --headless editors --installed` trên máy này không tự thoát
  (đã bị kill sau timeout) → discovery dựa vào quét thư mục chuẩn; khi cài Editor, thư mục `Hub\Editor\<ver>`
  sẽ được nhận diện trực tiếp. `parse_installed_editors` vẫn có unit test cho format Hub.
- **GUID theo content hash**: re-import nội dung **đổi** sẽ tạo GUID mới trừ khi `.meta` cũ tồn tại (khi đó GUID
  được giữ nguyên có chủ đích để tránh duplicate trong Unity database). Đây là lựa chọn bảo toàn identity.
- **`SceneEditor` ledger là in-memory theo từng editor**: writer exclusion được ép trong một ledger; kiểm chứng
  đa tiến trình/OS-level thuộc `wind-platform::isolation` (WA09), không lặp lại trong WP13.
- **Chưa wiring `SceneEditor`/`UnityProjectManifest` vào composition root runtime/CLI**: API crate đã sẵn sàng;
  wiring thật để milestone sau.

## 8. Chi Phí & Rollback
- **Cost delta**: 0 USD — không gọi API/model/network; chỉ logic in-process + file tạm deterministic + probe host cục bộ.
- **Rollback**: xóa 5 file `src/{discovery,ingest,manifest,scene,diagnostics}.rs` và
  `tests/system/wp13_unity_slice.rs`; revert `src/{error,lib}.rs`, `Cargo.toml`, `README.md`, `compatibility.md`,
  `apps/cli/src/deps.rs`, `runtime/wind-runtime/Cargo.toml`, `Cargo.lock`.
- **Next dependency**: milestone kế tiếp có thể cài Unity Editor 2021.3+ để chạy batchmode thật, và wiring
  `SceneEditor`/`UnityProjectManifest` vào runtime/CLI.
