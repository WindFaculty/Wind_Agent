# wind-capture compatibility

Ma trận này trung thực về những gì đã đo. `SUPPORTED` chỉ dùng khi có một lần chạy
thật trên phần cứng/OS; hành vi chỉ chứng minh bằng fixture là `CONTRACT` và không
được quảng bá là hỗ trợ phần cứng. `NOT_RUN` = chưa xác minh.

| Area | Backend | State | Evidence |
|---|---|---|---|
| WGC monitor/window/region frames | Windows Graphics Capture | CONTRACT | `src/video/`, `src/worker/` (ports + fixture queue) |
| GPU frames → encoder | hardware encoder | CONTRACT | `src/encoding/` (probe/selection) |
| Microphone / system loopback | WASAPI | CONTRACT | `src/audio/` (routes, grants, drift) |
| Segment container (fMP4) | fixture muxer | CONTRACT | `src/segments/container.rs` |
| Mã hoá H.264 + mux MP4 thật qua FFmpeg | `FFmpegTool` (`WIND_FFMPEG`/`WIND_FFPROBE` hoặc `PATH`, `h264_nvenc` → fallback `libx264`) | CONTRACT | `src/media/mod.rs` |
| Lần chạy encode/remux 1080p60 thật | FFmpeg 8.x trên máy tham chiếu (chú thích trong `src/media/mod.rs` ghi 8.1.2; code chỉ khoá `PINNED_FFMPEG_MAJOR = 8`) | NOT_RUN | chưa xác minh |
| External decode oracle | `ffprobe` + `ffmpeg -f null -` | CONTRACT | `src/media/mod.rs` (`DecodeReport`, AC12) |
| Persistent segment store (`.part` + atomic rename + sha256) | real filesystem | SUPPORTED | `src/segments/disk.rs` |
| Segment ledger + crash recovery | in-memory store | CONTRACT | `src/segments/recovery.rs` |
| Native crash tail isolation | real filesystem | CONTRACT | `src/native/` (AC14) |
| Đo mất frame khi crash (measured loss) | hardware run | NOT_RUN | chưa xác minh |
| Export từ segment đã finalize | `concat_copy` (concat demuxer, `-c copy`) | CONTRACT | `src/media/mod.rs` |
| OS/GPU/driver matrix, real WGC/WASAPI soak | target hardware | NOT_RUN | WA06.P5 evidence bundle |

Profiles (`src/profile.rs`): `efficient` (1280x720@30), `balanced` (1920x1080@30),
`quality` (2560x1440@60). Một profile chỉ được quảng bá sau một lần soak đo được
trên thiết bị mục tiêu; cả ba hiện vẫn là `CONTRACT`.
