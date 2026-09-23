# Recorder API contract

**Owner:** Recorder service. **Sources:** Wind Studio Recording Window,
explicit external window handle, or selected monitor. **Status:** target
contract for P13/P14; current capture is synthetic in the P00 audit.

## Session operations

```text
recording_start(RecordingConfig) -> RecordingStarted
recording_status(RecordingId)   -> RecordingStatus
recording_stop(RecordingId)     -> RecordingCompleted | RecordingInterrupted
recording_export(RecordingId)   -> ExportCompleted | ExportFailed
```

The caller selects and authorizes the capture source. The default tutorial
source is the dedicated Wind Studio Recording Window so provider keys, system
prompts, logs, approvals, and unrelated application windows stay outside the
capture. External HWND and monitor capture are explicit alternatives, not
implicit desktop capture.

## Configuration and result

```rust
struct RecordingConfig {
    source: CaptureSource,
    width: u32,              // target 1920
    height: u32,             // target 1080
    frames_per_second: u32,  // target 60
    video_encoder: VideoEncoder, // target NVENC when available
    audio: AudioConfig,
    segment_duration: Duration,
    output_resource: WorkspaceResource,
}

struct RecordingCompleted {
    recording_id: RecordingId,
    segments: Vec<SegmentReceipt>,
    timeline: Option<WorkspaceResource>,
    session_manifest: WorkspaceResource,
    actual_video: VideoTrackSummary,
    actual_audio: Vec<AudioTrackSummary>,
}
```

Use Windows Graphics Capture (WGC) for window/monitor frames, NVENC for the
target GPU encode path, WASAPI loopback for system audio, and a separately
selected microphone source for microphone audio. System and microphone audio
are separate tracks. Record actual dimensions, frame rate, encoder, audio
sources, timestamps, dropped-frame counts, and segment checksums in the
manifest. A request that cannot meet its configured capture/encode contract
returns an explicit error; it must not claim the target format from settings
alone.

## Segments, recovery, and export

Write independently recoverable MKV segments and finalize each segment before
advancing its durable index. A process crash preserves earlier finalized
segments and marks the session interrupted. Recovery lists verified segments
and never silently presents a partial file as complete. MP4 export remuxes
verified segments and commits the final artifact atomically; it does not
re-encode unless a separately named operation requests that behavior.

The recorder emits typed lifecycle events (`RecordingStarted`,
`SegmentFinalized`, `RecordingInterrupted`, `RecordingCompleted`,
`ExportCompleted`, `ExportFailed`) through the Audit Event API and provides
stable artifact references for the mission timeline. File effects are subject
to workspace policy and the Execution Broker.

## Privacy and lifecycle

Capture is limited to the selected source. The Recording Window uses a fixed,
recording-safe layout and does not display agent internals or sensitive UI.
Notifications and overlays are suppressed or excluded where supported. The
user can stop recording at any time. Microphone capture is explicit and
separately indicated; no microphone is enabled merely because loopback audio
is selected.

## Current state

The P00 audit found an FFmpeg path that produces a decodable MP4 from generated
test video and tone. It did not find a real screen capture or system-audio
source in that path. P13 must prove a real WGC/NVENC/WASAPI recording on
Windows; P14 adds Recording Mode and action timeline integration.

