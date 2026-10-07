/**
 * Recording + capture-capability mocks — test-only.
 *
 * The recording commands are real in production (the host dispatches them to
 * the capture plugin through the integration gate), so these handlers exist
 * only for frontend tests; `test-only.ts` is the single importer and
 * `src/test/mocks.ts` registers them inside `setupMockBackend()`. The shapes
 * mirror `wind-runtime`'s recording handler: the integration envelope with the
 * plugin's `output`, and the segment list both inside `output.segment_records`
 * and hoisted to `segments` on a stop.
 */
import { registerMockHandler } from "../../../shared/ipc/mock";
import type {
  RecordingControlView,
  RecordingSegmentRecord,
} from "../../../shared/types/recording";

export const MOCK_SEGMENT: RecordingSegmentRecord = {
  segment_id: "seg-000001",
  state: "FINALIZED",
  codec: "H264",
  container: "mp4",
  has_audio: false,
  started_at_ms: 1_780_000_000_000,
  ended_at_ms: 1_780_000_004_200,
  time_span_ms: 4_200,
  byte_len: 12_582_912,
  sha256: "a".repeat(64),
  frame_count: 252,
  dropped_frames: 0,
  recovery_required: false,
  finalize_reason: null,
};

export const MOCK_EXPORT_PATH = "D:\\recordings\\exports\\art-take-1.mp4";

/** A healthy capture capability, as `integration_status` reports it. */
export const CAPTURE_READY = {
  available: true,
  note: "capability state reported by the host",
  integrations: [
    {
      integration_id: "capture",
      capability: "capture",
      version: "1.0.0",
      health: "Healthy" as const,
      supported_operations: [
        "capture.start",
        "capture.pause",
        "capture.resume",
        "capture.stop",
        "capture.status",
        "capture.marker",
        "capture.export",
      ],
      permissions: [],
      degraded_reason: null,
    },
  ],
};

/** The digest-pin failure a dev checkout without the sidecar reports. */
export const CAPTURE_UNAVAILABLE = {
  available: true,
  note: "capability state reported by the host",
  integrations: [
    {
      integration_id: "capture",
      capability: "capture",
      version: "unknown",
      health: "Unavailable" as const,
      supported_operations: [],
      permissions: [],
      degraded_reason:
        "plugin capture has no sha256 pin or target\\debug\\wind-capture-plugin.exe.sha256 sidecar",
    },
  ],
};

function envelope(output: RecordingControlView["output"]): RecordingControlView {
  return {
    operation_id: `iop_${output.operation ?? "control"}`,
    attempt_id: "att_mock",
    status: "Succeeded",
    effect_status: "Committed",
    deduplicated: false,
    external_operation_id: null,
    revisions: [],
    artifacts: [],
    diagnostics: [],
    output,
  };
}

export function registerFilmRecordingMocks(): void {
  registerMockHandler("integration_status", async () => CAPTURE_READY);

  registerMockHandler("recording_start", async (raw) => {
    const query = (raw ?? {}) as { query?: { title?: string } };
    const recordingId = "rec-take-1";
    void query;
    return envelope({
      recording_id: recordingId,
      operation: "start",
      state: "recording",
      applied: true,
      replayed: false,
      detail: null,
    });
  });

  registerMockHandler("recording_stop", async () => {
    const stopped = envelope({
      recording_id: "rec-take-1",
      operation: "stop",
      state: "stopped",
      applied: true,
      replayed: false,
      detail: null,
      segments: 1,
      segment_records: [MOCK_SEGMENT],
    });
    return { ...stopped, segments: [MOCK_SEGMENT] };
  });

  registerMockHandler("recording_export", async () =>
    envelope({
      recording_id: "rec-take-1",
      export_id: "art-take-1",
      artifact_id: "art-take-1",
      merged: true,
      sources: ["seg-000001"],
      byte_len: MOCK_SEGMENT.byte_len,
      sha256: MOCK_SEGMENT.sha256,
      path: MOCK_EXPORT_PATH,
      duration_ms: MOCK_SEGMENT.time_span_ms,
      frame_count: MOCK_SEGMENT.frame_count,
      container: "mp4",
    }),
  );

  registerMockHandler("film_artifact_attach", async (raw) => {
    const query = (raw ?? {}) as {
      query?: { stageId?: string; artifacts?: { kind: string; label: string; location: string; version?: number; sizeBytes?: number | null }[] };
    };
    const artifacts = query.query?.artifacts ?? [];
    return artifacts.map((artifact, index) => ({
      id: `art-mock-${index + 1}`,
      kind: artifact.kind,
      label: artifact.label,
      location: artifact.location,
      version: artifact.version ?? 1,
      createdAt: 1_780_000_000_000,
      sizeBytes: artifact.sizeBytes ?? null,
    }));
  });
}
