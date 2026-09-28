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
   accepted oracle. A `.wseg` file is never reported as a decodable video, and a
   real segment is published verbatim rather than wrapped — `finalize_container`
   skips the framing, and `container::validate` refuses a record whose declared
   container contradicts its bytes.
10. The persistent disk store publishes by atomic rename from `.part`; every
     published segment carries a sha256 and the manifest is persisted
     atomically. Disk admission is a hard reserve floor backed by a virtual
     free-space limit in tests, never by filling the real volume. A store with
     no free-space probe reports *unknown*, not infinite space.
11. A segment id is minted from the *store*, not from a counter, so two
    recordings over one store and a process restart both skip ids that already
    exist. A published segment is never replaced.
12. A tool that cannot be measured is refused. Acceptance thresholds report an
    undefined metric as an error, a broken oracle is a tool error rather than a
    verdict about the data, and recovery surfaces a file it cannot explain
    instead of leaving it invisible. Recovery never deletes.
13. Capture runs in its own process (`src/bin/wind-capture-plugin.rs`). A
    capture that faults takes its process down, not the runtime.
14. Screen and microphone capture are approval-gated capabilities
    (`screen.capture`, `audio.capture`). The grant pins the exact resource the
    worker will use, and the token is read from the call arguments — a schema
    that refused the token would make the approval impossible to present.
15. A segment's `frame_count` and `dropped_frames` are the *source's* measurements.
    A synthetic segment says so in its `finalize_reason`; a zero there reads as
    "nothing was dropped" in a manifest treated as evidence, which is a claim
    the synthetic arm cannot support.
16. A source that goes quiet is reported, not silently held. `stale_at_ms` and
    `degraded` say when the capture stopped changing and how much of it was one
    held frame. Neither stops the encode: real pixels already on disk are worth
    more than an error that discards them.
17. Reclamation is never inferred. A published segment is removed only when it
    has a record, recovery does not classify it as a tail, and no live
    reference or TTL protects it — and the record is dropped before the bytes,
    so a crash between the two leaves a surfaced orphan rather than a record
    claiming media that does not exist.

