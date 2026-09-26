# Recording Architecture

Owner: `wind-capture` tại `features/recording/wind-capture/src/` —
`features/recording/wind-capture/src/control/recording.rs` (recording state
machine), `features/recording/wind-capture/src/video/` +
`features/recording/wind-capture/src/audio/` (capture source),
`features/recording/wind-capture/src/encoding/` (encoder selection),
`features/recording/wind-capture/src/segments/` (container, disk, export,
recovery), `features/recording/wind-capture/src/disk.rs` +
`features/recording/wind-capture/src/retention.rs`,
`features/recording/wind-capture/src/worker/recording.rs`. Media I/O nằm sau
port; grant contract tới từ `wind-integration-sdk` + `wind-security`.

Automation điều khiển nằm ở
`features/desktop-control/wind-integration-desktop/src/` và **không** được bypass
policy của desktop action (invariant 71).

```text
Video Intelligence — advisory (storyboard / scene plan)
          │
          ▼
Rust Video Controller  (wind-capture)
          │
          ├── Desktop Action Runtime  (wind-integration-desktop)
          ├── IDE Automation
          ├── Browser Automation  (wind-integration-browser)
          └── Presentation Automation
          │
          ▼
Recording State Machine
          │
   ┌──────┼───────────┐
   ▼      ▼           ▼
  WGC   WASAPI       Input
   │      │           │
   ▼      ▼           ▼
 D3D11   Audio      Events
   │      │           │
   └──────┼───────────┘
          ▼
       NVENC
          │
          ▼
     FFmpeg / libav
          │
          ▼
     MKV Segments
          │
          ▼
      Filesystem
          │
          ▼
      MP4 Remux
```

Bằng chứng kỹ thuật: [SP-07-recording.md](architecture/spikes/SP-07-recording.md)
và `spikes/SP-07-recording/evidence/run.json`. Đó là **bản ghi thăm dò thủ
công**, không phải bản chạy gate: NVENC 656 ms / libx264 683 ms cho 2 s encode
1080p30 đã đo thật, còn WGC, WASAPI loopback và capture đều `deferred`. File này
không có trường `passed`/`checks` như 6 spike kia, nên không suy ra được tỉ lệ
"PASS / BLOCKED" từ nó. State machine của `wind-capture` là phần đã implement.
