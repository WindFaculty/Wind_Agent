# WP11 — Handover: Unreal Cinematic Và FILM Pipeline (FILM-ACCEPT-01 / AC21)

## 1. Định Danh
- **Task ID**: `WP11-UNREAL-CINEMATIC-PIPELINE`
- **Milestone**: `M4 — Unreal cinematic và FILM pipeline`
- **Baseline Git SHA**: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- **Candidate**: working tree chưa commit, dựng trên baseline (kế thừa các thay đổi WP09/WP10 chưa commit: crate `wind-integration-blender`, `wind-integration-meshy`, member workspace và dev-dep runtime).
- **Acceptance**: `AC21`; Product Plan §3.2 (`FILM-ACCEPT-01`), §4, §WP11 (dòng 550–568), §10.
- **Máy thực tế**: `Unreal Engine 5.8.2` tại `C:\Program Files\Epic Games\UE_5.8` (`Engine\Binaries\Win64\UnrealEditor-Cmd.exe`); FFmpeg `8.1.2` (gyan.dev) trên `PATH`.

## 2. Phạm Vi & Kiến Trúc
Mở rộng crate `integrations/wind-integration-unreal/` (đúng vị trí §3 đề xuất), công khai qua `wind_integration_unreal`.

```text
discovery.rs     UnrealInstall: UNREAL_ENGINE_PATH -> C:\Program Files\Epic Games\UE_5.8 -> PATH;
                 probe Engine/Build/Build.version (không bật editor), lock 5.8.x (VersionLocked);
                 headless_command UnrealEditor-Cmd.exe (-run=MovieRenderPipeline -unattended
                 -nullrhi -nosplash -NoSound ...); HeadlessRunner: ProcessHeadlessRunner (bounded
                 wait) + FixtureHeadlessRunner deterministic.
ingest.rs        ingest_shot_from_blender (WP10 BlenderAssetManifest), ingest_shot_from_meshy
                 (WP09 AssetManifest) -> /Game/Cinematics/Shots/<shot_id>/{Meshes,Textures,Materials};
                 AC20-style integrity: MISSING_TEXTURE/MISSING_EXPORT/NO_MESH -> complete=false.
sequence.rs      Transform, CameraCut (focal/aperture/frame range), LightingPreset, DialogueTrack,
                 ShotDefinition, LevelSequenceRevision (sha256 canonical JSON); LevelSequence pin/
                 revise_with (tạo child revision), mutate_pinned -> UNREAL_FROZEN_REVISION.
render.rs        FrameRange (inclusive, contiguous_prefix/missing), RenderSettings::hd1080p60,
                 ShotRenderPlan (frame_file/scan_existing/missing_ranges/headless_command),
                 FrameRenderer port + FixtureFrameRenderer (PNG nhỏ hợp lệ, fail_at);
                 resume_shot_render -> ShotRenderReport { present_before, missing_before,
                 resumed_from, rendered, asset_creations = 0 } (AC21).
timeline.rs      ShotTimeline/ShotTimelineEntry + dirty tracking, render_timeline (chỉ render shot
                 dirty/mất clip, tái dùng clip sạch); FrameSequenceClipRenderer (frames -> h264);
                 MasterEncoder (FFmpeg concat demuxer -c copy, ffprobe duration, decode_oracle -f null -).
manifest.rs      ShotManifestEntry, UnrealSceneManifest (brief digest, Meshy asset/task ids, Blender
                 hashes, Unreal asset paths, sequence revision+sha256, shots, render settings,
                 master sha256/duration, asset_creations) + verify_master/verify_sequence.
checksum.rs      sha256_hex/sha256_file (sha2).
error.rs         Thêm VersionLocked/EngineNotFound/ProbeUnusable/IncompleteAsset/RenderInterrupted/
                 FrozenRevision/Io/Media + code().
lib.rs           Đăng ký 6 module mới + headless types, re-export tường minh (không glob).
```

Ràng buộc kiến trúc: mọi file `.rs` mới ≤ 1000 LOC (lớn nhất `discovery.rs` 549 LOC, còn lại
`render.rs` 438, `timeline.rs` 415, `sequence.rs` 384, `ingest.rs` 325 — healthy/review band);
không tên file blacklist; `cargo test -p wind-architecture-tests --locked` sạch 100%.

**Thay đổi dependency policy**: `wind-integration-unreal` được phép phụ thuộc nội bộ
`wind-integration-blender` và `wind-integration-meshy` (WP10/WP09) trong `apps/cli/src/deps.rs`.
Đây là cạnh acyclic, phản ánh đúng "WP11 tiêu thụ `.blend`/GLB/FBX + `BlenderAssetManifest`".

## 3. Hành Vi Trước → Sau
- **Trước**: Unreal crate chỉ có WA07 bridge/spike/checkpoint; chưa có discovery 5.8, chưa ingest
  từ Blender/Meshy, chưa Level Sequence, chưa MRQ frame export, chưa per-shot dirty, chưa resume
  frame, chưa remux master, chưa scene manifest.
- **Sau**:
  1. **Khóa engine + headless probe**: `discover()` dò `UNREAL_ENGINE_PATH`, install root Windows,
     `PATH`; đọc `Engine/Build/Build.version` (Major/Minor/Patch/Changelist/Branch) — nguồn version
     uỷ quyền, không bật editor; chỉ 5.8.x được nhận, series khác -> `UNREAL_VERSION_LOCKED`. Có
     `UnrealInstall::mock` và `FixtureHeadlessRunner` cho CI. `headless_command` dựng đúng lệnh
     `UnrealEditor-Cmd.exe <uproject> -run=MovieRenderPipeline -unattended -nullrhi ...`.
  2. **Ingest asset**: Blender WP10 -> mesh/texture/material + provenance `blender_file_hashes`;
     Meshy WP09 -> model/texture; layout `/Game/Cinematics/Shots/<shot_id>/...`; thiếu texture/export
     hoặc không có mesh -> `complete=false`, `require_complete()` -> `UNREAL_INCOMPLETE_ASSET`.
  3. **Level Sequence ghim revision**: ≥3 shots với camera cut/focal length/frame range/duration;
     serialize/deserialize JSON trùng khớp và `sha256` bất biến; sửa shot tạo child revision
     (`parent_revision`), revision cũ không đổi; sửa in-place revision đã ghim bị từ chối.
  4. **MRQ + resume (AC21)**: `ShotRenderPlan` scan frame sequence trên đĩa; crash ở frame 35/60 để
     lại frames 1–34; restart chỉ render 35–60 (`resumed_from=35`, `missing_before=[[35,60]]`),
     `asset_creations = 0` — không tạo lại asset Meshy/Blender.
  5. **Per-shot dirty + master**: đổi asset shot 2 -> chỉ shot 2 dirty; `render_timeline` re-encode
     shot 2, tái dùng clip shot 1/3 (sha clip không đổi); `concat -c copy` -> master MP4 1080p60;
     xác thực ngoài bằng `ffprobe` shape + `ffmpeg -f null -`.
  6. **Manifest**: `UnrealSceneManifest` ghim brief digest, Meshy ids, Blender hashes, Unreal paths,
     sequence revision/sha, shots, render settings, master sha256/duration; `verify_master` re-hash
     file thật, `verify_sequence` khớp revision đã ghim.

## 4. Files Đã Đọc / Đã Thay Đổi
- **Đọc**: `WindAgent_Product_Plan_eea879a_v1.md` (§3.2, §4, §WP11 dòng 550–568, §10 AC21);
  `integrations/wind-integration-unreal/src/{lib,adapter,bridge,error,fixture,resource,version}.rs`;
  `integrations/wind-integration-blender/src/{manifest,scene,discovery,effects}.rs`;
  `integrations/wind-integration-meshy/src/{lib,manifest}.rs`; `integrations/capture/src/media/mod.rs`;
  `tests/system/{wp06_recording,wp10_blender_interchange}.rs`; `tests/architecture/*.rs`;
  `crates/wind-architecture-tests/src/lib.rs`; `runtime/wind-runtime/Cargo.toml`;
  `runtime/wind-runtime/tests/dependency_rules.rs`; `apps/cli/src/deps.rs`; `.tasks/wp10_handover.md`, `.tasks/wp11_task.md`.
- **Thêm mới**: `integrations/wind-integration-unreal/src/{discovery,ingest,sequence,render,timeline,manifest,checksum}.rs`;
  `tests/system/wp11_unreal_cinematic.rs`; `.tasks/wp11_handover.md`.
- **Sửa**:
  - `integrations/wind-integration-unreal/Cargo.toml` (+ `wind-integration-blender`,
    `wind-integration-meshy`, `sha2`; + dev-dep `tempfile`);
  - `integrations/wind-integration-unreal/src/{error,lib}.rs`; `README.md`; `compatibility.md`;
  - `runtime/wind-runtime/Cargo.toml` (+ test target `wp11_unreal_cinematic`);
  - `apps/cli/src/deps.rs` (+ allowed_internal cho `wind-integration-unreal`);
  - `Cargo.lock` (crate edges mới; `--locked` sạch).

## 5. Tests Đã Chạy Thực Tế
Môi trường: Windows, toolchain 1.97.1, UE 5.8.2 thật, FFmpeg 8.1.2 thật.

| Command | Kết quả | Ghi chú |
|---|---|---|
| `cargo check --workspace --locked` | PASS, sạch | |
| `cargo test -p wind-integration-unreal --locked` | **23 passed / 0 failed** | unit |
| `cargo test -p wind-runtime --test wp11_unreal_cinematic --locked` | **5 passed / 0 failed** | ~0.9s, UE discovery + FFmpeg thật |
| `cargo test -p wind-architecture-tests --locked` | **100% PASS** | 7 suite |
| `cargo test -p wind-runtime --test dependency_rules --locked` | 2 passed | |
| `cargo clippy -p wind-integration-unreal --locked --all-targets` | 0 warning | |

5 kịch bản hệ thống (`tests/system/wp11_unreal_cinematic.rs`):
1. `test_unreal_engine_discovery_and_headless_probe`
2. `test_asset_ingest_from_blender_manifest`
3. `test_level_sequence_revision_and_shot_definitions`
4. `test_ac21_crash_render_resumes_missing_frame_range_without_recreating_assets`
5. `test_ac21_per_shot_dirty_rebuild_and_master_export`

## 6. Bằng Chứng & Artifact
- **Discovery**: `[WP11] discovered Unreal Engine 5.8.2 at C:\Program Files\Epic Games\UE_5.8\Engine\Binaries\Win64\UnrealEditor-Cmd.exe`; mock 5.7.4 -> `UNREAL_VERSION_LOCKED`; `probe_root` cho cùng version/executable; lệnh headless chứa `-run=MovieRenderPipeline`, `-unattended`, `-nullrhi`.
- **Ingest**: Blender manifest healthy -> 1 static mesh + 1 texture + 1 material, mọi `unreal_path` bắt đầu `/Game/Cinematics/Shots/shot_01/`; thiếu texture -> `MISSING_TEXTURE` + `UNREAL_INCOMPLETE_ASSET`; Meshy manifest -> model+texture `complete=true`.
- **Sequence**: 3 shots / 105 frames / 1.75s; JSON round-trip bằng nhau và `sha256` ổn định; child revision giữ focal shot 2 = 85.0 trong khi revision 1 vẫn 50.0 và hash không đổi; in-place edit ghim -> `UNREAL_FROZEN_REVISION`.
- **AC21 resume**: crash tại frame 35 -> frames 1–34 tồn tại (34 frame); restart render đúng `35..=60`; `asset_creations = 0`; `[WP11] resumed shot_02 from frame 35; asset creations = 0`.
- **AC21 master**: lần 1 render cả 3 shot; đổi asset shot 2 -> `dirty_shots == ["shot_02"]`; lần 2 `rendered=["shot_02"]`, `reused=["shot_01","shot_03"]`, sha clip shot 1/3 không đổi; master `[WP11] master 1750ms / 1080p60 h264, 3 clips, asset creations = 0`; `require_hd1080p60` + decode oracle PASS; `verify_master`/`verify_sequence` OK.
- **LOC mới**: `discovery.rs` 549 (review band, < ngưỡng fail 1000); system test 470.

## 7. Giới Hạn / Unknown
- **Live acceptance = PASS_EXTERNAL** cho discovery (UE 5.8.2 thật) và master export (FFmpeg 8.1.2 thật). Không gọi API/network, cost delta = 0.
- **MRQ chưa render pixel thật**: một lệnh `MovieRenderPipeline` headless đầy đủ cần `.uproject` thật + shader warm-up + GPU (hoặc `-nullrhi` làm mất một số hiệu ứng post). Trong gate, phần render shot dùng `FrameSequenceClipRenderer` + `FixtureFrameRenderer` deterministic rồi encode/master bằng FFmpeg thật; hợp đồng lệnh headless (`headless_command`) và fallback (`FixtureHeadlessRunner`) đã được kiểm. Cần phiên nghiệm thu GPU để có bằng chứng pixel MRQ.
- Khi máy **không** có UE 5.8.x, test 1 in `[WP11][BLOCKED_EXTERNAL]` và chạy hợp đồng trên mock; khi **không** có FFmpeg, test 5 in `[WP11][BLOCKED_EXTERNAL]` và bỏ qua encode — không fail giả.
- Chưa đấu WP11 vào CLI/host composition root như WP09/WP10 (đặt sẵn API crate để runtime wiring sau).
- `discovery.rs` nằm dải review (549 LOC) do gộp cả headless runner; có thể tách `headless.rs` nếu muốn healthy band.

## 8. Chi Phí & Rollback
- **Cost delta**: 0 USD — không gọi API/model/network; chỉ đọc filesystem UE, chạy FFmpeg local.
- **Rollback**: xóa `integrations/wind-integration-unreal/src/{discovery,ingest,sequence,render,timeline,manifest,checksum}.rs`, `tests/system/wp11_unreal_cinematic.rs`; revert `integrations/wind-integration-unreal/{Cargo.toml,README.md,compatibility.md,src/error.rs,src/lib.rs}`, `runtime/wind-runtime/Cargo.toml`, `apps/cli/src/deps.rs`, `Cargo.lock`.
- **Next dependency**: WP12 (memory/skill/beta evolution) dùng FILM evidence của WP11; WP14 release cần bằng chứng MRQ GPU thật.
