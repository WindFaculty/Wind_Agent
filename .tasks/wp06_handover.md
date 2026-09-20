# WP06 Handover — Recorder Native 1080p60

- Task: `WP06-RECORDER-NATIVE-1080P60`
- Baseline commit: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- Date: 20/09/2026 (Asia/Ho_Chi_Minh)
- Status: implemented; `cargo check --workspace --locked` sạch; bộ gate WP06 5/5 pass; FND-05 khắc phục bằng FFmpeg 8.1.2 thật (`h264_nvenc`).

## 1. Key files modified / added

| File | Change |
|---|---|
| `integrations/capture/src/media/mod.rs` | **New.** Bridge FFmpeg với binary được ghim (8.1.2): `FFmpegTool::discover`, chọn encoder (`h264_nvenc` → `libx264`), `encode_motion_clip` (nguồn chuyển động `testsrc2` 1920x1080@60 + AAC), `probe` (ffprobe JSON), `decode_oracle` (`ffmpeg -i … -f null -`), `concat_copy` (remux thật bằng concat demuxer). `MediaSpec::hd1080p60()` + `require_hd1080p60` là oracle AC12. |
| `integrations/capture/src/segments/disk.rs` | **New.** `DiskSegmentStore`: ghi `.part`, fsync, **atomic rename** sang `<id>.mp4/.mkv/.seg`, sha256 mỗi segment, manifest JSON atomic, disk reserve với **virtual free-space** (test không lấp ổ thật). |
| `integrations/capture/src/native/mod.rs` | **New.** `NativeRecorder` ghi segment 1080p60 thật (admission trước khi encode), `simulate_crash_tail` cô lập tail; `recover` decode mọi segment finalized bằng oracle và đo media mất (bytes/ms, ≤ 1 segment); `export_master` remux bằng FFmpeg. |
| `integrations/capture/src/audio/mod.rs` | Thêm `AvSyncMonitor`/`AvSyncSample`: đo offset A/V theo monotonic timecode, ngưỡng 80 ms, ghi nhận device loss (không tự đổi route). |
| `integrations/capture/src/error.rs` | Thêm variant `FFmpegUnavailable`, `MediaCommandFailed`, `MediaProbeFailed`, `MediaProfileMismatch`, `StoreIo`. |
| `integrations/capture/src/lib.rs`, `segments/mod.rs`, `Cargo.toml` | Wire module mới, re-export, thêm dev-dep `tempfile`. |
| `integrations/capture/README.md`, `ARCHITECTURE.md`, `compatibility.md` | Cập nhật routing, invariant 9–10, ma trận backend (native path = SUPPORTED). |
| `tests/system/wp06_recording.rs` | **New.** 5 gate scenarios AC12/AC14/AC15 + disk reserve + persistent store. |
| `runtime/wind-runtime/Cargo.toml` | Đăng ký test target `wp06_recording`. |

## 2. FND-05 — khắc phục triệt để

- Video production là **H.264/MP4 thật** do FFmpeg muxer sinh (không đổi đuôi `.wseg`).
- Oracle ngoài WindAgent: `ffprobe` xác nhận `h264`, `1920x1080`, `60/1`; `ffmpeg -v error -i <file> -f null -` exit 0 trên cả segment lẫn master.
- Encoder trên máy: `h264_nvenc` (RTX 5060, đã chứng minh WP00); fallback `libx264`. Phần còn lại `WSEG` giữ cho test/recovery nội bộ, không nằm trong path production media.

## 3. WP06 gate test results

Command: `cargo test -p wind-runtime --test wp06_recording --locked`

| Test Name | Result |
|---|---|
| `test_ac12_recorder_1080p60_decode_oracle_pass` | **PASS** |
| `test_ac14_crashed_tail_recovery_keeps_finalized_segments_decodable` | **PASS** |
| `test_disk_reserve_threshold_prevents_disk_exhaustion` | **PASS** |
| `test_persistent_segment_store_atomic_publish_and_manifest` | **PASS** |
| `test_audio_drift_measurement_and_device_loss` | **PASS** |

Bằng chứng đo được (AC12): master `1920x1080`, `r_frame_rate=60/1`, `codec=h264`, 600 frame cho 2 segment 5 giây, `has_audio=true`, decode toàn file exit 0.

## 4. Kiểm thử bao phủ

| Command | Result |
|---|---|
| `cargo check --workspace --locked` | **clean** |
| `cargo test -p wind-capture --locked` | **42 passed** |
| `cargo test -p wind-runtime --test recording_gates --locked` | **5 passed** |
| `cargo test -p wind-runtime --test wp06_recording --locked` | **5 passed** |
| `cargo test -p wind-architecture-tests --locked` | **19 passed** (file-size, forbidden-imports, dependency-direction, module-boundaries, public-surface) |
| `cargo test --workspace --locked --no-fail-fast -- --skip e2e_06_cancel_terminates_a_running_process` | **toàn bộ PASS** |

## 5. Ghi chú / giới hạn

- **Pre-existing timing failure** `runtime/wind-runtime/tests/g04_e2e.rs::e2e_06_cancel_terminates_a_running_process`: task `Failed` trước khi cancel 100 ms kịp tới (AppContainer exec `powershell Start-Sleep` fail nhanh trong môi trường này). Đã được ghi nhận từ WA01–WA10 và WP01/02/05 là lỗi baseline; WP06 (không chạm runtime lib) tái lập y hệt nên được loại khỏi lượt chạy workspace.
- Disk threshold test dùng **virtual free-space** (`DiskSegmentStore::set_available_bytes`) — không ghi tràn ổ C: thật.
- File production mới đều ≤ 1000 LOC (`media` 470, `native` 326, `disk` 372).
- Backend WGC/WASAPI thật vẫn là port `CONTRACT` (chờ WP06.P5 soak trên máy đích); đường encode/mux/store/decode đã là `SUPPORTED` với FFmpeg ngoài.
