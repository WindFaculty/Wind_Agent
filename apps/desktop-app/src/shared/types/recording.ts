/**
 * Recording contract (desktop/10-film-recording).
 *
 * A recording is owned by the capture plugin process and reached through the
 * host's integration gate, so the response payload is the integration receipt
 * plus the plugin's own output — **snake_case on the wire**, unlike the
 * camelCase film views. The renderer reads `output.state` and
 * `output.segment_records`; `segments` is the same list hoisted by the runtime
 * for `recording_stop`/`recording_status` so a caller does not have to walk
 * into the envelope.
 *
 * The capture plugin's contract lives in
 * `features/recording/wind-capture/src/adapter/contract.rs`.
 */
import type { ArtifactKind } from "./film";

export interface RecordingStartQuery {
  /** Normally minted by the backend; a caller may pin one for tests. */
  recordingId?: string;
  targetId?: string;
  targetKind?: "monitor" | "window" | "region";
  title?: string;
  /**
   * The operator's approval token for screen capture. Screen capture is a
   * High-risk capability and the broker refuses a start without one; the
   * desktop has no approval UI yet, so a start without it reports the
   * `PolicyDenied` reason honestly.
   */
  approvalId?: string;
}

export interface RecordingIdQuery {
  recordingId: string;
}

export interface RecordingExportQuery {
  recordingId: string;
  exportId?: string;
  /** Absent means "every decodable segment of the recording". */
  segmentIds?: string[];
}

export type RecordingState = "idle" | "recording" | "paused" | "stopped";
export type RecordingSegmentState = "WRITING" | "FINALIZED" | "VERIFIED";

/** One segment as the plugin's manifest records it. */
export interface RecordingSegmentRecord {
  segment_id: string;
  state: RecordingSegmentState;
  codec: string;
  container: string;
  has_audio: boolean;
  started_at_ms: number;
  ended_at_ms: number | null;
  time_span_ms: number;
  byte_len: number;
  sha256: string;
  frame_count: number;
  dropped_frames: number;
  recovery_required: boolean;
  finalize_reason: string | null;
}

/**
 * The capture plugin's observation. Every field beyond the control receipt is
 * operation-specific: `segment_records` on stop/status, the artifact metadata
 * on export.
 */
export interface RecordingOutput {
  recording_id?: string;
  operation?: string;
  state?: RecordingState;
  applied?: boolean;
  replayed?: boolean;
  detail?: string | null;
  total_frames?: number;
  dropped_frames?: number;
  segments?: number;
  segment_records?: RecordingSegmentRecord[];
  export_id?: string;
  artifact_id?: string;
  merged?: boolean;
  sources?: string[];
  byte_len?: number;
  sha256?: string;
  path?: string | null;
  duration_ms?: number | null;
  frame_count?: number | null;
  container?: string | null;
}

/** The durable integration receipt envelope `integration_dispatch` renders. */
export interface RecordingControlView {
  operation_id: string;
  attempt_id: string;
  status: string;
  effect_status: string;
  deduplicated: boolean;
  external_operation_id: string | null;
  revisions: string[];
  artifacts: unknown[];
  diagnostics: unknown;
  output: RecordingOutput;
  /** Hoisted from `output.segment_records` on stop/status. */
  segments?: RecordingSegmentRecord[];
}

/** One artifact to attach to a film stage (recorded segment(s)). */
export interface AttachArtifactRequest {
  kind: ArtifactKind;
  label: string;
  location: string;
  version?: number;
  sizeBytes?: number | null;
}

export interface FilmArtifactAttachQuery {
  filmId: string;
  stageId: string;
  artifacts: AttachArtifactRequest[];
}
