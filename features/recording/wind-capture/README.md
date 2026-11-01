# wind-capture

WA06 capture, encode and mux contract kit. Capture is an independent process:
it owns the recording/segment state and the bounded media pipeline, and
it never depends on the UI or the model loop.

## IF YOU NEED TO CHANGE

| Area | Path |
|---|---|
| Typed capture errors | `src/error.rs` |
| Quality profiles, buffer limits, acceptance thresholds | `src/profile.rs` |
| Recording state machine, targets, control receipts | `src/control/recording.rs` |
| Idempotency ledger and command vocabulary | `src/control/mod.rs` |
| Bounded frame queue and drop policy | `src/video/mod.rs` |
| Audio routes, grants, drift and device loss | `src/audio/mod.rs` |
| Encoder probe and bounded fallback | `src/encoding/mod.rs` |
| Segment ledger, staging and atomic publish | `src/segments/mod.rs` |
| Persistent disk store, `.part` staging + atomic rename | `src/segments/disk.rs` |
| Segment container format and decode | `src/segments/container.rs` |
| Crash recovery reconciliation | `src/segments/recovery.rs` |
| Export finalized segments | `src/segments/export.rs` |
| FFmpeg encode/mux bridge and decode oracle | `src/media/` |
| Native recorder, crash tail isolation, master export | `src/native/` |
| Worker lifecycle, recording and event handlers | `src/worker/` |
| Disk reserve admission | `src/disk.rs` |
| Retention classes, references and TTL | `src/retention.rs` |
| Integration adapter over the recording commands | `src/adapter.rs` |
| Deterministic fixtures | `src/fixture.rs` |
| Real screen capture (WGC), audio capture (WASAPI) | `src/wgc/` |
| Plugin process entry point | `src/bin/wind-capture-plugin.rs` |

## Test entrypoint

```powershell
cargo test -p wind-capture --locked -- --test-threads=1
cargo test -p wind-runtime --features system-gates --test recording_gates --locked -- --test-threads=1
cargo test -p wind-runtime --features system-gates --test wp06_recording --locked -- --test-threads=1
```

The `--features system-gates` is not optional: without it `cargo test -p
wind-runtime` compiles **zero** of those tests.

Test `requires_real_hardware_a_real_monitor_region_and_endpoints` yêu cầu màn hình,
microphone và FFmpeg thật; thiếu thiết bị sẽ báo lỗi. GitHub-hosted CI không có
microphone bảo đảm, nên loại riêng test này khỏi job workspace và ghi rõ hardware
capture **NOT VERIFIED**. Chạy workflow thủ công với `capture_hardware=true` trên
runner có các label `self-hosted`, `Windows`, `capture-hardware` để thu evidence.
Các test còn lại vẫn chạy trên hosted runner.

Probe concurrency là một thử nghiệm phần cứng riêng, được feature-gate và
`#[ignore]` để không chạy ngoài ý muốn:

```powershell
cargo test -p wind-capture --features capture-hardware-probe -- --ignored --test-threads=1
```

## Which path produces which file

`CaptureWorker` takes a `SegmentSource` (`src/worker/recording.rs`). The two arms
are not interchangeable and neither is a recording by accident:

| Arm | The segment is | Used by |
|---|---|---|
| `Synthetic` | a `WSEG` header plus 16 bytes of frame metadata per frame | CI and every machine with no display. Not video — and the record's `finalize_reason` says exactly that, because its `frame_count`/`dropped_frames` are queue counters, not a capture's |
| `Real` | a real H.264/AAC MP4 from `wgc::run`, published verbatim | the product |

A real segment is **not** wrapped in the internal framing container:
`SegmentLedger::finalize_container` publishes the staged bytes as they are, and
`container::validate` cross-checks the manifest's declared container against the
bytes. A record that claims `mp4` over `WSEG` bytes is refused rather than
published.

## Backends

`src/wgc/` is the real capture backend: Windows Graphics Capture through
`windows-capture` 2.0.1 for frames (monitor, window, and a crop of either) and
WASAPI through `wasapi` 0.24.0 for microphone and system loopback. It was
measured running — 2560x1600 RGBA at 30/1 fps encoded to H.264 by `h264_nvenc`,
confirmed by `ffprobe` and `ffmpeg -f null -`. Two limits are known and load
bearing: WGC has no region primitive, so a region is a crop of the captured item
in the item's own coordinates; and `WGC → WASAPI → WGC` in one process has faulted
with `STATUS_ACCESS_VIOLATION`, so a recording that interleaves audio and video
across segments is refused rather than attempted. Both are in
`compatibility.md`, which is the authoritative list of what is measured versus
what is only a contract.

WGC is change-driven, so a static screen delivers nothing. `src/wgc/cadence.rs`
turns that into two reported facts rather than a silent freeze: `stale_at_ms`
when the source goes quiet, and `degraded` when the held-frame share crosses the
limit. Neither is an error, and neither stops the encode — discarding 30 s of
real video to make a point would be the larger lie, and the byte counter in
`AudioTrack` still works. A still screen and a vanished window are *not*
distinguishable from the consumer side, and `cadence.rs` says so rather than
implying it can tell them apart.

`src/media/` bridges a pinned external FFmpeg (major 8) for the encode and the
remux, plus an external decode oracle. The pin is enforced at runtime:
`discover()` refuses a binary that is not FFmpeg 8, or whose banner cannot
prove a major. The H.264 encoder choice is **probed**, not guessed: a hardware
encoder that FFmpeg advertises but cannot run (no GPU) is reported as a
downgrade to software with a reason, and an encoder list that cannot be read is
an error rather than a silent pick.

`src/native/` is the **synthetic** device-free path: it drives the same encoder,
muxer, segment store and crash recovery with FFmpeg's own test pattern as the
source. It is what `wp06_recording.rs` proves the machinery with, and it is not a
recording of anyone's screen. Do not delete it — CI depends on it.

`src/bin/wind-capture-plugin.rs` runs the whole crate as a separate process so
the host can drive it through the existing `ProcessPlugin` transport; a capture
that faults takes its process down, not the runtime.


