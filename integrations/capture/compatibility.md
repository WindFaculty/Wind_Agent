# wind-capture compatibility

This matrix is honest about what is measured. A row is `SUPPORTED` only when a
real hardware/OS run exists; fixture-backed behaviour is `CONTRACT` and is not
advertised as hardware support.

| Area | Backend | State | Evidence |
|---|---|---|---|
| WGC monitor/window/region frames | Windows Graphics Capture | CONTRACT | `src/video/`, `src/worker/` (ports + fixture queue) |
| GPU frames → encoder | hardware encoder | CONTRACT | `src/encoding/` (probe/selection) |
| Microphone / system loopback | WASAPI | CONTRACT | `src/audio/` (routes, grants, drift) |
| Segment container (fMP4) | fixture muxer | CONTRACT | `src/segments/container.rs` |
| Native 1080p60 H.264 encode + AAC mux | FFmpeg 8.1.2 (`h264_nvenc`/`libx264`) | SUPPORTED | `src/media/`, `tests/system/wp06_recording.rs` |
| External decode oracle | `ffprobe` + `ffmpeg -f null -` | SUPPORTED | `src/media/mod.rs` (AC12) |
| Persistent segment store (`.part` + atomic rename + sha256) | real filesystem | SUPPORTED | `src/segments/disk.rs` |
| Segment ledger + crash recovery | in-memory store | CONTRACT | `src/segments/recovery.rs` |
| Native crash tail isolation + measured loss | real filesystem | SUPPORTED | `src/native/` (AC14) |
| Export from finalized segments | FFmpeg concat demuxer (`-c copy`) | SUPPORTED | `src/media/` `concat_copy` |
| OS/GPU/driver matrix, real WGC/WASAPI soak | target hardware | NOT_RUN | WA06.P5 evidence bundle |

Profiles: `efficient` (720p30), `balanced` (1080p30), `quality` (1440p60). A
profile is advertised only after a measured soak on the target device.
