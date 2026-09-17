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
| Segment ledger + crash recovery | in-memory store | CONTRACT | `src/segments/recovery.rs` |
| Export from finalized segments | fixture muxer | CONTRACT | `src/segments/export.rs` |
| OS/GPU/driver matrix, real soak | target hardware | NOT_RUN | WA06.P5 evidence bundle |

Profiles: `efficient` (720p30), `balanced` (1080p30), `quality` (1440p60). A
profile is advertised only after a measured soak on the target device.
