# wind-capture — authority and invariants

## Authority

`wind-capture` owns the recording and segment state machine. The
desktop feature view renders a snapshot; it never owns timeline state. The
workspace capability owns artifact metadata and retention references; security
owns screen/mic grants. The control plane carries commands and metadata only —
media buffers never travel through the event JSON.

## Invariants

1. A recording target and its grants are pinned at start; no handler changes
   either implicitly. A changed target stops with `target_changed`.
2. Segments move `writing -> finalized -> verified`. Only `finalized`/`verified`
   records are decodable; an unfinished tail is `recovery_required` and is never
   reported as success.
3. Publish is atomic. A crash before publish leaves a staged tail that recovery
   flags, not a half-written "successful" segment.
4. The frame queue is bounded; drops are counted and are part of the recording
   metrics. Memory cannot grow without bound under encoder contention.
5. Each audio route is captured under its own grant. A lost device is terminal;
   switching requires a separate granted control call.
6. Every mutating control call carries a request id and is idempotent; a replay
   returns the first receipt without a second effect.
7. Disk has a reserve floor. Below it the worker finalizes the open segment and
   stops with `low_disk` rather than truncating silently.
8. A lost host does not stop capture: recording continues under the still-valid
   grant, an interruption marker is added and automation pauses. Revocation and
   emergency stop remain control paths that reach the worker.
9. The native media path is not the internal framing container. Production
   segments and the exported master are real H.264/MP4 bytes produced by the
   pinned external FFmpeg; `ffprobe` and `ffmpeg -f null -` are the only
   accepted oracle. A `.wseg` file is never reported as a decodable video.
10. The persistent disk store publishes by atomic rename from `.part`; every
    published segment carries a sha256 and the manifest is persisted
    atomically. Disk admission is a hard reserve floor backed by a virtual
    free-space limit in tests, never by filling the real volume.
