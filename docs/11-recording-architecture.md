# Recording Architecture

```text
Video Intelligence — Python
          │
          │ storyboard / scene plan
          ▼
Rust Video Controller
          │
          ├── Desktop Action Runtime
          │
          ├── IDE Automation
          │
          ├── Browser Automation
          │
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
