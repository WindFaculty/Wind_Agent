# TASK — desktop/10-film-recording

> Format theo `wind_agent_v1.md` mục 38. Agent phải đọc file này trước khi code.

## Task ID

`desktop/10-film-recording`

## Branch

`desktop/10-film-recording` (worktree `D:\code_ca_nhan\WindAgent-wt-10-recording`)

## Base SHA

`6a0a85b` (`feat(desktop/03-film-core): persistent film project and production pipeline`,
tip của `desktop/03-film-core`; cha là `4604319` Foundation).

## Goal

`wind_agent_v1.md` mục 32: biến capture WGC/WASAPI/FFmpeg đã có sẵn thành production
path thật: film UI → desktop IPC → integration dispatch → capture plugin → WGC →
NVENC/libx264 → segments → film artifact. Hỗ trợ screen + system audio + microphone
(ở mức contract của plugin hiện có), start/pause/resume/stop, segments, export.

## Recon (bằng chứng file:line)

| Sự thật | Bằng chứng |
|---|---|
| Capture adapter + 6 tool đã có, worker idempotent | `features/recording/wind-capture/src/adapter.rs:19-26`, `adapter/contract.rs:19-26` |
| Plugin process thật, digest sidecar bắt buộc | `features/recording/wind-capture/src/bin/wind-capture-plugin.rs:336-361`; `config/integrations.toml`; `runtime/wind-runtime/src/composition/integrations.rs:584-601` |
| `ControlClient::integration_dispatch` không có caller production | `runtime/wind-runtime/src/control/client.rs:484-509`; grep toàn repo chỉ thấy test/system |
| `IntegrationRuntime::dispatch` đã là đường thật duy nhất | `runtime/wind-runtime/src/composition/integrations.rs:379-488` |
| Long-running `capture.start` giữ lease theo `holder`; holder khác sẽ conflict | `integrations/sdk/wind-integration-sdk/src/effect.rs:143-150`; `runtime/workspace/wind-workspace/src/resources/lease.rs:164-179` |
| Stop hiện không trả segment list (output chỉ có receipt) | `features/recording/wind-capture/src/adapter.rs:235-250`, `contract.rs:80-104` |
| Real capture chạy đồng bộ lúc finalize, span = `segment_max_ms` (mặc định 10s) | `worker/recording.rs:511-530`, `worker/recording.rs:139-157`, `control/recording.rs:156` (10_000) |
| ShootingPage read-only | `apps/desktop-app/src/features/film/pages/ShootingPage.tsx:88-99` |
| `stage_artifacts` đã đủ cột để gắn recording (kind `other`) | `migrations/sqlite/0018_film_core.sql:89-104`; `film/repository.rs:45-55` |
| film mocks test-only | `apps/desktop-app/src/features/film/mocks/test-only.ts` |

## Contract patch của branch (deliberate)

`docs/desktop/OWNERSHIP.md` mục 2 nói `bindings.ts`/`commands.ts`/`shared/**` là Foundation.
Branch này **cố ý** mở rộng bề mặt V1 (7 lệnh + 1 file type mới) như brief yêu cầu; không
copy-paste component, không sửa feature khác. Patch gồm:

- 7 lệnh Tauri mới: `recording_start`, `recording_pause`, `recording_resume`,
  `recording_stop`, `recording_status`, `recording_export`, `film_artifact_attach`.
- 7 `ControlMethod` mới trong `wind-protocol` (cùng tên) + control handler trong
  `wind-runtime`, đi qua đúng `IntegrationRuntime::dispatch` (không side channel).
- Type DTO mới: `apps/desktop-app/src/shared/types/recording.ts` (file mới; không sửa
  `film.ts` đóng băng). Response recording dùng **snake_case** đúng payload integration;
  `film_artifact_attach` trả `StageArtifact[]` camelCase như film contract.
- Query struct Tauri vẫn `#[serde(rename_all = "camelCase")]` theo OWNERSHIP mục 2.

## Quyết định kỹ thuật

1. **`holder = recording_id`** cho mọi dispatch capture. `capture.start` là
   `EffectClass::LongRunning` nên gate giữ lease `screen:<target>` + `recording:<id>`
   (`effect.rs:148`); arbiter cho cùng holder tái acquire
   (`lease.rs:170-172`), nên pause/resume/stop/status/export tiếp tục được. Holder khác
   sẽ `ResourceConflict` — đúng fail-closed.
2. **Segment list**: adapter `capture.stop` và `capture.status` trả thêm
   `segment_records` (mảng `SegmentRecord` đầy đủ). `segments` (số) của status giữ
   nguyên. Output schema được khai tương ứng để test schema-pass.
3. **Export**: thêm operation thứ 7 `capture.export`:
   - arm WSEG (synthetic): `segments::export::export_finalized` (merge trong store).
   - arm MP4/MKV (real): `native::export_master` (ffmpeg concat demuxer, pinned FFmpeg
     đã discover lúc handshake) ghi `exports/<export_id>.mp4`.
   `DiskSegmentStore` mở lại từ `root` cho arm real; adapter giữ `export_root` qua
   `with_disk_store`.
4. **Span thật**: `capture_real_segment` clamp span còn `now - segment.started_at`
   (≤ `segment_max_ms`) thay vì luôn 10s — recording ngắn không còn capture thừa.
   Deep limitation (không có background capture loop) ghi rõ ở Known limitations.
5. **`film_artifact_attach`**: `FilmStudio::attach_artifacts` ghi `stage_artifacts`
   transactionally, kind whitelist theo CHECK của 0018, trả list đọc lại từ DB. Không
   migration mới.
6. **Profile**: `DesktopSettings::recording_profile` (1080p60/1600p60/720p30) map
   sang profile plugin (balanced/quality/efficient) trong `AppCore::recording_start`.

## Owned files (dự kiến)

Rust:

- `core/protocol/wind-protocol/src/control.rs`
- `schemas/control-envelope.schema.json` (regenerate)
- `runtime/wind-runtime/src/control/integration.rs` (factor dispatch helper)
- `runtime/wind-runtime/src/control/recording.rs` (mới)
- `runtime/wind-runtime/src/control/handler.rs` (+arms), `control/client/recording.rs` (mới), `control/client/film.rs`
- `runtime/wind-runtime/src/control/mod.rs`
- `runtime/wind-runtime/tests/recording_control.rs` (mới)
- `infrastructure/adapters/wind-adapters/src/film/studio.rs`, `film/views.rs`,
  `film/repository.rs` (nếu cần), `tests/film_core.rs`
- `features/recording/wind-capture/src/adapter.rs`, `adapter/contract.rs`,
  `adapter/tests.rs`, `worker/recording.rs`, `bin/wind-capture-plugin.rs`,
  `segments/disk.rs` (mở `sha256_file`), `lib.rs` nếu cần
- `apps/desktop-app/src/core/recording.rs` (mới), `core/film.rs`, `core.rs`
- `apps/desktop-app/src/commands/recording.rs` (mới), `commands/mod.rs`, `main.rs`
- `apps/desktop-app/src/commands/film.rs` (+film_artifact_attach)

Frontend:

- `apps/desktop-app/src/shared/types/recording.ts` (mới)
- `apps/desktop-app/src/bindings.ts`, `apps/desktop-app/src/commands.ts` (contract patch)
- `apps/desktop-app/src/features/film/pages/ShootingPage.tsx`
- `apps/desktop-app/src/features/film/mocks/recording.ts` (mới, test-only),
  `mocks/test-only.ts`
- `apps/desktop-app/src/features/film/recording.test.tsx` (mới)

Khác: `TASK.md` (file này), `runtime/wind-runtime/Cargo.toml` (thêm `wind-security`
vào `[dev-dependencies]`, cùng version), `apps/desktop-app/gen/schemas/*.json` (Tauri gen
theo registry), `apps/desktop-app/src/features/film/production.test.tsx` (nút Capture take
→ Record take). `architecture-debt.toml` không đổi (số đo gate không vượt trần).

## Tests

- `wind-capture`: plugin synthetic arm qua framed RPC — stop trả `segment_records`,
  `capture.export` merge WSEG; handshake 7 operation; unknown tool vẫn bị từ chối.
  Real WGC/WASAPI **không chạy được trong CI** (cần desktop + WASAPI session).
- `wind-runtime/tests/recording_control.rs`: e2e control plane — `film_artifact_attach`
  persist qua SQLite thật; `recording_*` khi plugin/digest thiếu trả lỗi UNAVAILABLE
  trung thực (`CapabilityUnsupported`) và không ghi row nào; idempotency replay.
- `wind-adapters/tests/film_core.rs`: attach artifacts persist + validate kind/stage/film.
- `cargo test -p wind-desktop-app --locked -- --test-threads=1` (ui_contract reconcile).
- Frontend: ShootingPage record control — READY (start/stop/attach), UNAVAILABLE khi
  `integration_status` báo capture unavailable, lỗi start surfaced.

## Acceptance

- `cargo check -p wind-desktop-app -p wind-runtime -p wind-host -p wind-capture --locked` xanh.
- 7 lệnh real (không stub), đi qua integration_dispatch; ui_contract xanh.
- `cargo test -p wind-desktop-app --locked -- --test-threads=1`,
  `cargo test -p wind-architecture-tests --locked --no-fail-fast -- --test-threads=1` (19),
  `npx vitest run`, `npm run typecheck` xanh.

## Trạng thái 7 lệnh (REAL/PARTIAL, có file:line)

| Lệnh | Trạng thái | Đường thật |
|---|---|---|
| `recording_start` | REAL* | `control/recording.rs:82` → `integration_dispatch` → `capture.start` |
| `recording_pause` / `recording_resume` | REAL* | `control/recording.rs:115` → `capture.pause`/`capture.resume` |
| `recording_stop` | REAL* | `control/recording.rs:115` → `capture.stop`, `segment_records` trong `adapter.rs:250-280` |
| `recording_status` | REAL* | `capture.status` + `segment_records` (`adapter.rs:288-300`) |
| `recording_export` | PARTIAL | `capture.export` mới; WSEG merge `segments/export.rs:26`, MP4/MKV remux `native::export_master` (`adapter.rs:332-460`). Real export cần pinned FFmpeg (đã là điều kiện handshake). |
| `film_artifact_attach` | REAL | `FilmStudio::attach_artifacts` (`studio.rs:500`) ghi `stage_artifacts`, không migration mới (kind `other`) |

`*` = cần approval token cho ScreenCapture (xem limitations). Không còn stub ở module nào;
`film_artifact_attach` nằm trong `commands/film.rs`, 6 lệnh recording trong
`commands/recording.rs`.

## Known limitations (kết quả thật)

- **Real WGC/WASAPI không chạy được trong CI.** CI chỉ chạy synthetic arm:
  `wind-capture/src/bin/wind-capture-plugin.rs` unit tests (`Arm::Synthetic`) chạy trọn
  stop (segment list) + export qua framed RPC. Real path cần Windows desktop session.
  Bằng chứng launch thật (plugin + sidecar, có/không approval) ở
  `runtime/wind-runtime/tests/recording_control.rs` — test tự skip khi plugin chưa build.
- **Approval gate cho ScreenCapture.** Broker từ chối `capture.start` không có
  `approval_id` (`wind-security/src/broker/mod.rs:488-503`, High risk). Branch này
  chuyển tiếp `approval_id` (protocol optional field + client + AppCore query) nhưng
  **chưa có UI cấp approval**; gated test tự grant trên broker đúng shape request
  (actor/capability/resource/session/task/arguments). Không có grant endpoint/UI là gap
  nền tảng, không phải stub của branch.
- **Một segment thật cho mỗi session, capture tại stop.** Plugin không có background
  capture loop: `CaptureRecording::capture_real_segment` (`worker/recording.rs:511-556`)
  gọi `wgc::run` đồng bộ lúc finalize, span = thời lượng session clamp `segment_max_ms`
  (`worker/recording.rs:535`, default 10_000 tại `control/recording.rs:156`), clamp mới
  thay vì luôn 10s. Nghĩa là pixels được ghi tại thời điểm stop, không phủ toàn timeline;
  chuỗi segment nền cần capture pump (desktop/11-12). Metadata segment (id, state,
  container, span, sha256, frame counts, reason) là số đo thật từ `wgc::run`.
- **`recording_stop` trả list đầy đủ** qua `segment_records` (và hoist `segments`), không
  còn "một receipt trống". Segment của session trước có thể xuất hiện sau restart plugin
  là cùng manifest — list là ledger của recording, không phải của riêng lần stop.
- **Export real** dùng ffmpeg concat demuxer, cần pinned FFmpeg (thiếu → handshake
  UNAVAILABLE, fail-closed); file export nằm `<root>/exports/<export_id>.<ext>`, sources
  giữ nguyên; WSEG export ghi `<root>/artifacts/<export_id>`.
- **Contract patch** ngoài owned files: `bindings.ts`, `commands.ts`,
  `shared/types/recording.ts`, `main.rs` registry (109 → 116 lệnh). `schema generate`
  cũng regen `apps/desktop-app/gen/schemas/*.json` (Tauri gen, tracked). Không thêm
  dependency runtime; `wind-security` chỉ thêm vào `[dev-dependencies]` của
  `wind-runtime` (cùng version, `Cargo.lock` không đổi) cho gated approval test.

## Kết quả gate (chạy thật, không commit)

| Gate | Kết quả |
|---|---|
| `cargo check -p wind-desktop-app -p wind-runtime -p wind-host -p wind-capture --locked` | PASS |
| `cargo test -p wind-capture --locked -- --test-threads=1` | PASS — 188 lib + 11 plugin + 0 doc |
| `cargo test -p wind-runtime --test recording_control --locked -- --test-threads=1` | PASS — 4/4 (launch thật với sidecar + approval, start/pause/resume qua plugin process) |
| `cargo test -p wind-runtime --lib --locked` | PASS — 73 (có 2 test mới của recording handler) |
| `cargo test -p wind-adapters --test film_core --locked` | PASS — 12 |
| `cargo test -p wind-desktop-app --locked -- --test-threads=1` | PASS — 31 unit + p01 + p04 5/5 (+1 ignored) + ui_contract 5/5 |
| `cargo test -p wind-protocol --locked` | PASS — 30 |
| `cargo test -p wind-architecture-tests --locked --no-fail-fast -- --test-threads=1` | PASS — 19/19 |
| `cargo run -p wind-cli -- schema generate` + `schema check --dir schemas` | PASS — 7 artifacts |
| `python scripts/generate-capability-catalog.py --check` | PASS — 20 capabilities |
| `npx vitest run` | PASS — 13 files / 115 tests |
| `npm run typecheck` | PASS |

## Kết quả còn thiếu (biết trước)

- `cargo test -p wind-runtime --locked` (không gate) có suite `delegation_join_production`
  đỏ pre-existing (thiếu `wind-blender-plugin.exe` + sidecar cạnh test exe), không do
  branch — như branch 03 ghi nhận ở cùng base.
- Chưa chạy được real WGC/WASAPI end-to-end trong session này vì stop sẽ mở device thật;
  launch + start/pause/resume thật (approval-gated) đã chạy với plugin process thật.
