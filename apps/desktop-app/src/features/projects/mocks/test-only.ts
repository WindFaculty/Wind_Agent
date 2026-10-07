/**
 * Test-only mock handlers for the final-output catalog. Owner: desktop/04-projects.
 *
 * Production no longer installs these: the four `projects_*` commands are real
 * Rust commands, so `call()` falls through to Tauri IPC. This module exists so
 * `src/test/mocks.ts` keeps fixture-backed UI tests deterministic; it must
 * never be imported by production code (`app/bootstrap/mocks.ts` does not).
 *
 * Projects stores final outputs only (`wind_agent_v1.md` section 13). Ids and
 * film links follow the canon in `docs/desktop/OWNERSHIP.md` section 3.
 * Registering resets the store, so tests start from canon every time.
 */
import { registerMockHandler, scenarioList } from "../../../shared/ipc/mock";
import type { ExportRequest, OutputByIdQuery, ProjectOutput, ProjectOutputDetail } from "../../../shared/types/projects";
import { AppError } from "../../../shared/types/common";

const HOUR = 3_600_000;
const OUTPUT_ROOT = String.raw`D:\code_ca_nhan\some-project\output`;

/**
 * A tiny inline SVG poster. Real renders would be file URLs; the mock keeps
 * everything local so no fixture depends on the network.
 */
const POSTER_ORBIT = `data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='320' height='180'%3E%3Crect width='320' height='180' fill='%230b1220'/%3E%3Ccircle cx='160' cy='88' r='36' fill='none' stroke='%234cc9f0' stroke-width='3'/%3E%3Cpath d='M112 88h96' stroke='%234cc9f0' stroke-width='3'/%3E%3C/svg%3E`;

interface ProjectMockStore {
  outputs: ProjectOutputDetail[];
  sequence: number;
}

function output(seed: Omit<ProjectOutputDetail, "createdAt"> & { createdAt?: number }): ProjectOutputDetail {
  return { createdAt: seed.createdAt ?? seed.renderedAt, ...seed };
}

function buildStore(): ProjectMockStore {
  const now = Date.now();
  return {
    sequence: 0,
    outputs: [
      output({
        id: "out-otr-e1-v3",
        title: "Orbital Tide — Episode 1",
        episode: "S1E1",
        filmId: "film-otr-001",
        filmSourceTitle: "Orbital Tide — Episode 1",
        posterUrl: POSTER_ORBIT,
        durationSec: 420,
        width: 1920,
        height: 1080,
        fps: 24,
        renderedAt: now - 6 * HOUR,
        version: 3,
        sizeBytes: 1_288_490_188,
        container: "mp4",
        status: "ready",
        videoUrl: null,
        outputLocation: `${OUTPUT_ROOT}\\orbital-tide\\episode-1\\orbital_tide_e1_v3.mp4`,
        metadata: {
          codec: "H.264 High",
          audio: "AAC 48 kHz stereo",
          bitrate: "18.6 Mbps",
          color: "Rec.709",
        },
      }),
      output({
        id: "out-otr-e2-v1",
        title: "Orbital Tide — Episode 2",
        episode: "S1E2",
        filmId: "film-otr-002",
        filmSourceTitle: "Orbital Tide — Episode 2",
        posterUrl: null,
        durationSec: 645,
        width: 1920,
        height: 1080,
        fps: 24,
        renderedAt: now - 30 * 60_000,
        version: 1,
        sizeBytes: null,
        container: "mp4",
        status: "exporting",
        videoUrl: null,
        outputLocation: `${OUTPUT_ROOT}\\orbital-tide\\episode-2\\orbital_tide_e2_v1.mp4`,
        metadata: { stage: "audio mux", progress: "62%" },
      }),
      output({
        id: "out-otr-e1-v2",
        title: "Orbital Tide — Episode 1",
        episode: "S1E1",
        filmId: "film-otr-001",
        filmSourceTitle: "Orbital Tide — Episode 1",
        posterUrl: null,
        durationSec: 420,
        width: 1920,
        height: 1080,
        fps: 24,
        renderedAt: now - 9 * 24 * HOUR,
        version: 2,
        sizeBytes: 1_180_000_000,
        container: "mp4",
        status: "ready",
        videoUrl: null,
        outputLocation: `${OUTPUT_ROOT}\\orbital-tide\\episode-1\\orbital_tide_e1_v2.mp4`,
        metadata: { codec: "H.264 High", audio: "AAC 48 kHz stereo", supersededBy: "out-otr-e1-v3" },
      }),
      output({
        id: "out-otr-teaser-v1",
        title: "Orbital Tide — Teaser",
        episode: null,
        filmId: "film-otr-001",
        filmSourceTitle: "Orbital Tide — Episode 1",
        posterUrl: POSTER_ORBIT,
        durationSec: 62,
        width: 3840,
        height: 2160,
        fps: 30,
        renderedAt: now - 3 * 24 * HOUR,
        version: 1,
        sizeBytes: 402_653_184,
        container: "mov",
        status: "ready",
        videoUrl: null,
        outputLocation: `${OUTPUT_ROOT}\\orbital-tide\\teaser\\orbital_tide_teaser_v1.mov`,
        metadata: { codec: "ProRes 422 HQ", audio: "PCM 48 kHz stereo", color: "Rec.2020" },
      }),
      output({
        id: "out-ceres-doc-v1",
        title: "Ceres Station — Flythrough",
        episode: null,
        filmId: null,
        filmSourceTitle: null,
        posterUrl: null,
        durationSec: 96,
        width: 1920,
        height: 1080,
        fps: 24,
        renderedAt: now - 2 * 24 * HOUR,
        version: 1,
        sizeBytes: null,
        container: "mp4",
        status: "failed",
        videoUrl: null,
        outputLocation: `${OUTPUT_ROOT}\\ceres-station\\ceres_flythrough_v1.mp4`,
        metadata: { error: "render node lost at frame 1834", retryable: "true" },
      }),
    ],
  };
}

let store: ProjectMockStore = buildStore();

function toSummary(detail: ProjectOutputDetail): ProjectOutput {
  return {
    id: detail.id,
    title: detail.title,
    episode: detail.episode,
    filmId: detail.filmId,
    posterUrl: detail.posterUrl,
    durationSec: detail.durationSec,
    width: detail.width,
    height: detail.height,
    fps: detail.fps,
    renderedAt: detail.renderedAt,
    version: detail.version,
    sizeBytes: detail.sizeBytes,
    container: detail.container,
    status: detail.status,
  };
}

function requireOutput(outputId: string): ProjectOutputDetail {
  const detail = store.outputs.find((item) => item.id === outputId);
  if (!detail) {
    throw new AppError({ code: "NOT_FOUND", message: `output ${outputId} not found`, retryable: false });
  }
  return detail;
}

function unwrap<T>(raw: unknown): T {
  return (raw as { query: T }).query;
}

export function registerProjectsTestMocks(): void {
  store = buildStore();

  registerMockHandler("projects_outputs_list", async () =>
    scenarioList([...store.outputs].sort((a, b) => b.renderedAt - a.renderedAt).map(toSummary)),
  );

  registerMockHandler("projects_output_get", async (raw) => {
    const { outputId } = unwrap<OutputByIdQuery>(raw);
    return { ...requireOutput(outputId) };
  });

  registerMockHandler("projects_open_folder", async (raw) => {
    const { outputId } = unwrap<OutputByIdQuery>(raw);
    requireOutput(outputId);
    return { opened: true };
  });

  registerMockHandler("projects_export", async (raw) => {
    const request = unwrap<ExportRequest>(raw);
    requireOutput(request.outputId);
    // Mirror the real backend: copy/reveal complete synchronously, transcode is
    // a typed capability error until the ffmpeg branch lands.
    if (request.target === "transcode") {
      throw new AppError({
        code: "UNAVAILABLE",
        message: "transcode is not wired yet: ffmpeg delivery is a later branch",
        retryable: false,
      });
    }
    store.sequence += 1;
    return { jobId: `job-export-${store.sequence}` };
  });
}
