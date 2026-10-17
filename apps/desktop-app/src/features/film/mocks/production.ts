/**
 * Film production fixtures and handlers — test-only.
 * Owner: film production (assets tab, scenes, shots, shooting, edit, review).
 *
 * Imported only by `test-only.ts` (which `src/test/mocks.ts` calls); the
 * production bootstrap stopped registering film mocks when the 18 `film_*`
 * commands became real (desktop/03-film-core).
 *
 * Fixtures are canon-consistent with `core.ts`: `film-otr-001` carries the
 * three script scenes and nine storyboard shots; `film-otr-002` is untouched
 * (empty scenes/shots) and only references three assets, matching its
 * `sceneCount: 0`, `shotCount: 0`, `assetRefCount: 3` summary.
 *
 * Unreal starts unavailable. The Edit fixture simulates an available Resolve
 * scripting lane so the submit flow is reachable; tests can switch it to the
 * unavailable state without relying on the host machine.
 */
import { AppError } from "../../../shared/types/common";
import type { RenderShotQuery } from "../../../shared/types/film-shooting";
import type {
  ArtifactsQuery,
  EditView,
  FilmIdQuery,
  ReviewView,
  Scene,
  ShootingView,
  Shot,
  ShotsQuery,
  StageArtifact,
} from "../../../shared/types/film";
import { registerMockHandler, scenarioList } from "../../../shared/ipc/mock";

interface ProductionState {
  scenes: Record<string, Scene[]>;
  shots: Record<string, Shot[]>;
  shooting: Record<string, ShootingView>;
  edits: Record<string, EditView>;
  reviews: Record<string, ReviewView>;
  artifacts: Record<string, StageArtifact[]>;
}

/** Film ids core.ts defines; production data hangs off these only. */
const FILM_IDS = ["film-otr-001", "film-otr-002"];

const UNREAL_MESSAGE = "Film workflow can continue until Shooting.";
const DAVINCI_UNAVAILABLE =
  "No DaVinci Resolve edit lane on this machine (simulated): Resolve is not installed";
const DAVINCI_AVAILABLE =
  "Resolve 21.0.4: external scripting answered; the scripting lane is preferred (simulated)";
/** Output the simulated Resolve lane produces; the real path is a file on disk. */
export const MOCK_EDIT_OUTPUT = "renders/otr-e1/cut-v1.edl";

/**
 * Test-only engine switch: the fixtures default to `unavailable` (the honest
 * CI state), and a test that exercises the enabled render action flips this.
 */
let engineAvailable = false;

let state: ProductionState = buildFixtures();

export function setFilmShootingAvailable(available: boolean): void {
  engineAvailable = available;
  for (const filmId of FILM_IDS) {
    const view = state.shooting[filmId];
    if (!view) continue;
    view.engineStatus = available ? "available" : "unavailable";
    view.engineMessage = available ? "unreal 5.8.2 (test fixture)" : UNREAL_MESSAGE;
  }
}

export function registerFilmProductionMocks(): void {
  state = buildFixtures();
  engineAvailable = false;

  registerMockHandler("film_scenes_list", async (raw) => {
    const { filmId } = (raw as { query: FilmIdQuery }).query;
    requireFilm(filmId);
    return scenarioList(state.scenes[filmId] ?? []).map(clone);
  });

  registerMockHandler("film_shots_list", async (raw) => {
    const { filmId, sceneId } = (raw as { query: ShotsQuery }).query;
    requireFilm(filmId);
    const shots = (state.shots[filmId] ?? []).filter((shot) => !sceneId || shot.sceneId === sceneId);
    return scenarioList(shots).map(clone);
  });

  registerMockHandler("film_shooting_get", async (raw) => {
    const { filmId } = (raw as { query: FilmIdQuery }).query;
    requireFilm(filmId);
    return clone(state.shooting[filmId] ?? emptyShooting());
  });

  registerMockHandler("film_shooting_render", async (raw) => {
    const { filmId, shotId } = (raw as { query: RenderShotQuery }).query;
    requireFilm(filmId);
    const view = state.shooting[filmId] ?? emptyShooting();
    if (view.engineStatus !== "available") {
      throw new AppError({
        code: "UNAVAILABLE",
        message: view.engineMessage ?? UNREAL_MESSAGE,
        retryable: false,
      });
    }
    const now = Date.now();
    const takeNumber = view.takes.filter((take) => take.shotId === shotId).length + 1;
    const queued = view.renderQueue.some((row) => row.shotId === shotId);
    view.renderQueue = queued
      ? view.renderQueue.map((row) =>
          row.shotId === shotId
            ? { ...row, state: "done" as const, progressPct: 100, startedAt: now }
            : row,
        )
      : [
          { shotId, label: shotId, progressPct: 100, state: "done" as const, startedAt: now },
          ...view.renderQueue,
        ];
    view.takes = [
      ...view.takes,
      {
        shotId,
        take: takeNumber,
        at: now,
        ok: true,
        note: "rendered 48 frames through Movie Render Queue",
      },
    ];
    return clone(view);
  });

  registerMockHandler("film_edit_get", async (raw) => {
    const { filmId } = (raw as { query: FilmIdQuery }).query;
    requireFilm(filmId);
    return clone(state.edits[filmId] ?? emptyEdit());
  });

  registerMockHandler("film_edit_submit", async (raw) => {
    const { filmId } = (raw as { query: FilmIdQuery }).query;
    requireFilm(filmId);
    const edit = state.edits[filmId] ?? emptyEdit();
    if (edit.toolStatus !== "available") {
      throw new AppError({
        code: "UNAVAILABLE",
        message: edit.toolMessage ?? DAVINCI_UNAVAILABLE,
        retryable: false,
      });
    }
    edit.renderJob = { state: "done", progressPct: 100, outputLocation: MOCK_EDIT_OUTPUT };
    return clone(edit);
  });

  registerMockHandler("film_review_get", async (raw) => {
    const { filmId } = (raw as { query: FilmIdQuery }).query;
    requireFilm(filmId);
    return clone(state.reviews[filmId] ?? emptyReview());
  });

  registerMockHandler("film_artifacts_list", async (raw) => {
    const { filmId } = (raw as { query: ArtifactsQuery }).query;
    requireFilm(filmId);
    return scenarioList(state.artifacts[filmId] ?? []).map(clone);
  });
}

/* --------------------------------------------------------------- fixtures -- */

function buildFixtures(): ProductionState {
  const now = Date.now();
  return {
    scenes: { "film-otr-001": buildScenes(), "film-otr-002": [] },
    shots: { "film-otr-001": buildShots(), "film-otr-002": [] },
    shooting: { "film-otr-001": buildShooting(now), "film-otr-002": emptyShooting() },
    edits: { "film-otr-001": buildEdit(), "film-otr-002": emptyEdit() },
    reviews: { "film-otr-001": buildReview(now), "film-otr-002": emptyReview() },
    artifacts: { "film-otr-001": buildArtifacts(now), "film-otr-002": buildUnstartedArtifacts(now) },
  };
}

function buildScenes(): Scene[] {
  return [
    {
      id: "scene-otr-e1-001",
      index: 1,
      slug: "cockpit-wake",
      title: "Cockpit wake",
      description: "Frost creeps across the canopy while the station hums a tone nobody asked for.",
      location: "INT. CERES STATION — COCKPIT",
      timeOfDay: "NIGHT",
      shots: 3,
      status: "done",
      assetIds: ["asset-hero-mika", "asset-model-ceres-cockpit", "asset-mat-glass-hud"],
      thumbnailUrl: "/mock/scenes/otr-e1-001.png",
    },
    {
      id: "scene-otr-e1-002",
      index: 2,
      slug: "hull-walkway",
      title: "Hull walkway",
      description: "A catwalk of ice strung over the terminator; the station's shadow swallows the horizon.",
      location: "EXT. CERES STATION — HULL WALKWAY",
      timeOfDay: "NIGHT",
      shots: 3,
      status: "ready",
      assetIds: ["asset-hero-mika", "asset-env-ceres-station", "asset-tex-hull-panel"],
      thumbnailUrl: "/mock/scenes/otr-e1-002.png",
    },
    {
      id: "scene-otr-e1-003",
      index: 3,
      slug: "tide-gate-chamber",
      title: "Tide gate chamber",
      description: "A cathedral of unlit machinery; the obsidian key hovers warm at its center.",
      location: "INT. TIDE GATE CHAMBER",
      timeOfDay: "CONTINUOUS",
      shots: 3,
      status: "shooting",
      assetIds: ["asset-hero-mika", "asset-prop-obsidian-key", "asset-env-ceres-station"],
      thumbnailUrl: null,
    },
  ];
}

function buildShots(): Shot[] {
  return [
    {
      id: "shot-otr-e1-001",
      sceneId: "scene-otr-e1-001",
      index: 1,
      label: "Mika alone in the cockpit",
      description: "Slow push past the consoles as the HUD throws cyan across the glass.",
      camera: { move: "dolly", lensMm: 35, frameRate: 24, resolution: "4096×2160", angle: "eye level" },
      durationSec: 6.5,
      takeCount: 3,
      selectedTake: 3,
      status: "rendered",
      renderUrl: "/mock/renders/otr-e1/001-t3.mp4",
      previewUrl: "/mock/renders/otr-e1/001-t3-preview.mp4",
      characterIds: ["char-mika"],
      environmentAssetId: "asset-model-ceres-cockpit",
      lightingPreset: "HUD cyan key + cold fill",
    },
    {
      id: "shot-otr-e1-002",
      sceneId: "scene-otr-e1-001",
      index: 2,
      label: "TYCHO's pressure readout fills the canopy",
      description: "Screen glow only; the telemetry racks up while Mika watches.",
      camera: { move: "static", lensMm: 24, frameRate: 24, resolution: "4096×2160", angle: "low angle" },
      durationSec: 3.2,
      takeCount: 1,
      selectedTake: 1,
      status: "rendered",
      renderUrl: "/mock/renders/otr-e1/002-t1.mp4",
      previewUrl: "/mock/renders/otr-e1/002-t1-preview.mp4",
      characterIds: ["char-tycho"],
      environmentAssetId: "asset-model-ceres-cockpit",
      lightingPreset: "Screen glow only",
    },
    {
      id: "shot-otr-e1-003",
      sceneId: "scene-otr-e1-001",
      index: 3,
      label: "Voss at the airlock, backlit",
      description: "Handheld over Voss's shoulder as the airlock cycles behind him.",
      camera: { move: "handheld", lensMm: 50, frameRate: 24, resolution: "4096×2160", angle: "over shoulder" },
      durationSec: 8,
      takeCount: 2,
      selectedTake: 2,
      status: "rendered",
      renderUrl: "/mock/renders/otr-e1/003-t2.mp4",
      previewUrl: "/mock/renders/otr-e1/003-t2-preview.mp4",
      characterIds: ["char-voss"],
      environmentAssetId: "asset-model-ceres-cockpit",
      lightingPreset: "Airlock rim light + haze",
    },
    {
      id: "shot-otr-e1-004",
      sceneId: "scene-otr-e1-002",
      index: 1,
      label: "Walkway in ice fog",
      description: "Crane down the catwalk; the station's shadow swallows the horizon.",
      camera: { move: "crane", lensMm: 18, frameRate: 24, resolution: "4096×2160", angle: "high angle" },
      durationSec: 5.5,
      takeCount: 1,
      selectedTake: null,
      status: "ready",
      renderUrl: null,
      previewUrl: null,
      characterIds: ["char-mika", "char-okafor"],
      environmentAssetId: "asset-env-ceres-station",
      lightingPreset: "Hard moon key + practical floods",
    },
    {
      id: "shot-otr-e1-005",
      sceneId: "scene-otr-e1-002",
      index: 2,
      label: "Okafor cuts the tether",
      description: "Long lens on Okafor's hands; frost blooms across the visor.",
      camera: { move: "static", lensMm: 85, frameRate: 24, resolution: "4096×2160", angle: "eye level" },
      durationSec: 4.2,
      takeCount: 1,
      selectedTake: null,
      status: "ready",
      renderUrl: null,
      previewUrl: null,
      characterIds: ["char-okafor"],
      environmentAssetId: "asset-env-ceres-station",
      lightingPreset: "Cold ambient + helmet lamps",
    },
    {
      id: "shot-otr-e1-006",
      sceneId: "scene-otr-e1-003",
      index: 1,
      label: "The obsidian key wakes",
      description: "Orbit the key as its glow becomes the only light source in the chamber.",
      camera: { move: "orbit", lensMm: 50, frameRate: 24, resolution: "4096×2160", angle: "eye level" },
      durationSec: 7.5,
      takeCount: 2,
      selectedTake: 2,
      status: "rendered",
      renderUrl: "/mock/renders/otr-e1/006-t2.mp4",
      previewUrl: "/mock/renders/otr-e1/006-t2-preview.mp4",
      characterIds: [],
      environmentAssetId: "asset-env-ceres-station",
      lightingPreset: "Key glow + rim",
    },
    {
      id: "shot-otr-e1-007",
      sceneId: "scene-otr-e1-003",
      index: 2,
      label: "Mika against the tide gate",
      description: "Dolly in on Mika's silhouette before the gate opens.",
      camera: { move: "dolly", lensMm: 35, frameRate: 24, resolution: "4096×2160", angle: "low angle" },
      durationSec: 6,
      takeCount: 1,
      selectedTake: null,
      status: "failed",
      renderUrl: null,
      previewUrl: null,
      characterIds: ["char-mika"],
      environmentAssetId: "asset-env-ceres-station",
      lightingPreset: "Gate glow key, silhouette",
    },
    {
      id: "shot-otr-e1-008",
      sceneId: "scene-otr-e1-003",
      index: 3,
      label: "Tide released, station floods with light",
      description: "Crane up as the gate opens and light spills through the chamber.",
      camera: { move: "crane", lensMm: 24, frameRate: 24, resolution: "4096×2160", angle: "high angle" },
      durationSec: 9.2,
      takeCount: 1,
      selectedTake: null,
      status: "rendering",
      renderUrl: null,
      previewUrl: null,
      characterIds: [],
      environmentAssetId: "asset-env-ceres-station",
      lightingPreset: "Bounce from gate + spill",
    },
    {
      id: "shot-otr-e1-009",
      sceneId: "scene-otr-e1-002",
      index: 3,
      label: "Park seals the inner hatch",
      description: "Pan with Park as she dogges the hatch and the walkway lights die.",
      camera: { move: "pan", lensMm: 50, frameRate: 24, resolution: "4096×2160", angle: "eye level" },
      durationSec: 3.8,
      takeCount: 0,
      selectedTake: null,
      status: "planned",
      renderUrl: null,
      previewUrl: null,
      characterIds: ["char-park"],
      environmentAssetId: "asset-env-ceres-station",
      lightingPreset: "Cold ambient + hatch strip",
    },
  ];
}

function buildShooting(now: number): ShootingView {
  return {
    renderEngine: "unreal",
    engineStatus: engineAvailable ? "available" : "unavailable",
    engineMessage: engineAvailable ? "unreal 5.8.2 (test fixture)" : UNREAL_MESSAGE,
    renderQueue: [
      { shotId: "shot-otr-e1-004", label: "Walkway in ice fog", progressPct: 0, state: "queued", startedAt: now - 12 * 60_000 },
      { shotId: "shot-otr-e1-005", label: "Okafor cuts the tether", progressPct: 0, state: "queued", startedAt: now - 12 * 60_000 },
      { shotId: "shot-otr-e1-008", label: "Tide released, station floods with light", progressPct: 62, state: "rendering", startedAt: now - 26 * 60_000 },
      { shotId: "shot-otr-e1-006", label: "The obsidian key wakes", progressPct: 100, state: "done", startedAt: now - 68 * 60_000 },
    ],
    takes: [
      { shotId: "shot-otr-e1-001", take: 3, at: now - 96 * 60_000, ok: true, note: null },
      { shotId: "shot-otr-e1-002", take: 1, at: now - 88 * 60_000, ok: true, note: null },
      { shotId: "shot-otr-e1-003", take: 2, at: now - 74 * 60_000, ok: true, note: null },
      { shotId: "shot-otr-e1-006", take: 2, at: now - 55 * 60_000, ok: true, note: "key glow flickers at frame 88; accepted for the edit" },
      { shotId: "shot-otr-e1-007", take: 1, at: now - 40 * 60_000, ok: false, note: "character solver dropped Mika's rig" },
      { shotId: "shot-otr-e1-008", take: 1, at: now - 25 * 60_000, ok: true, note: "preview take captured; full render in progress" },
    ],
  };
}

function emptyShooting(): ShootingView {
  return { renderEngine: "unreal", engineStatus: "unavailable", engineMessage: UNREAL_MESSAGE, renderQueue: [], takes: [] };
}

function buildEdit(): EditView {
  return {
    tool: "davinci",
    toolStatus: "available",
    toolMessage: DAVINCI_AVAILABLE,
    timeline: [
      {
        id: "track-video",
        label: "Video 1",
        kind: "video",
        clips: [
          { id: "clip-video-001", label: "Shot 001", startSec: 0, durationSec: 6.5, shotId: "shot-otr-e1-001" },
          { id: "clip-video-002", label: "Shot 002", startSec: 6.5, durationSec: 3.2, shotId: "shot-otr-e1-002" },
          { id: "clip-video-003", label: "Shot 003", startSec: 9.7, durationSec: 8, shotId: "shot-otr-e1-003" },
          { id: "clip-video-004", label: "Shot 004", startSec: 17.7, durationSec: 5.5, shotId: "shot-otr-e1-004" },
          { id: "clip-video-005", label: "Shot 005", startSec: 23.2, durationSec: 4.2, shotId: "shot-otr-e1-005" },
          { id: "clip-video-006", label: "Shot 006", startSec: 27.4, durationSec: 7.5, shotId: "shot-otr-e1-006" },
          { id: "clip-video-008", label: "Shot 008", startSec: 34.9, durationSec: 9.2, shotId: "shot-otr-e1-008" },
        ],
      },
      {
        id: "track-audio",
        label: "Ambience",
        kind: "audio",
        clips: [{ id: "clip-audio-001", label: "Station room tone", startSec: 0, durationSec: 44.1, shotId: null }],
      },
      {
        id: "track-music",
        label: "Score",
        kind: "music",
        clips: [{ id: "clip-music-001", label: "Orbital Tide cue v1", startSec: 4, durationSec: 30, shotId: null }],
      },
      {
        id: "track-voice",
        label: "Voice",
        kind: "voice",
        clips: [{ id: "clip-voice-001", label: "V.O. log — Mika", startSec: 34.9, durationSec: 9.2, shotId: "shot-otr-e1-008" }],
      },
      {
        id: "track-subtitle",
        label: "Subtitles EN",
        kind: "subtitle",
        clips: [
          { id: "clip-sub-001", label: "EN sub 1", startSec: 0.5, durationSec: 8, shotId: null },
          { id: "clip-sub-002", label: "EN sub 2", startSec: 17.7, durationSec: 5.5, shotId: null },
        ],
      },
    ],
    transitions: [
      { id: "tr-otr-e1-001", label: "Cross dissolve", atSec: 6.5 },
      { id: "tr-otr-e1-002", label: "Dip to black", atSec: 23.2 },
      { id: "tr-otr-e1-003", label: "Whip pan", atSec: 34.9 },
    ],
    colorStatus: "not_started",
    subtitles: [
      { id: "sub-en", language: "EN", lines: 42, done: true },
      { id: "sub-vi", language: "VI", lines: 42, done: false },
    ],
    renderJob: null,
  };
}

function emptyEdit(): EditView {
  return {
    tool: "davinci",
    toolStatus: "unavailable",
    toolMessage: DAVINCI_UNAVAILABLE,
    timeline: [],
    transitions: [],
    colorStatus: "not_started",
    subtitles: [],
    renderJob: null,
  };
}

/**
 * Test-only switch between the available and unavailable Edit states, so the
 * page's two panels are both reachable without a second fixture set. Turning
 * the tool off also clears the data a real unavailable backend could not have
 * produced; turning it on restores the fixture cut.
 */
export function setMockEditToolStatus(filmId: string, status: EditView["toolStatus"]): void {
  const current = state.edits[filmId] ?? emptyEdit();
  current.toolStatus = status;
  current.toolMessage = status === "available" ? DAVINCI_AVAILABLE : DAVINCI_UNAVAILABLE;
  if (status !== "available") {
    current.timeline = [];
    current.transitions = [];
    current.subtitles = [];
    current.renderJob = null;
  } else if (current.timeline.length === 0) {
    const fixture = buildEdit();
    current.timeline = fixture.timeline;
    current.transitions = fixture.transitions;
    current.subtitles = fixture.subtitles;
  }
  state.edits[filmId] = current;
}

function buildReview(now: number): ReviewView {
  return {
    status: "in_review",
    reviewers: [
      { name: "Film Director", role: "Orchestrator", state: "approved", note: null },
      {
        name: "Mara Chen",
        role: "Story Editor",
        state: "changes_requested",
        note: "Line 024 lands too soft after the reveal — give the beat a rest.",
      },
      { name: "Jules Renard", role: "VFX Supervisor", state: "pending", note: null },
    ],
    items: [
      {
        id: "rev-item-001",
        label: "Scene setup: airlock hatch continuity",
        stageKey: "scene_setup",
        state: "changes_requested",
        note: "The obsidian key leaves frame in shot 003; keep it visible.",
      },
      { id: "rev-item-002", label: "Shot 007 rig recoil", stageKey: "camera", state: "open", note: null },
      { id: "rev-item-003", label: "Key glow flicker at frame 88", stageKey: "lighting", state: "resolved", note: null },
      { id: "rev-item-004", label: "Script line 024 wording", stageKey: "script", state: "resolved", note: null },
      { id: "rev-item-005", label: "Walkway ice palette", stageKey: "scene_setup", state: "open", note: null },
      { id: "rev-item-006", label: "Final mix loudness", stageKey: "audio", state: "resolved", note: null },
    ],
    updatedAt: now - 20 * 60_000,
  };
}

function emptyReview(): ReviewView {
  return { status: "not_started", reviewers: [], items: [], updatedAt: Date.now() };
}

function buildArtifacts(now: number): StageArtifact[] {
  return [
    {
      id: "asset-hero-mika",
      kind: "asset",
      label: "Mika Reyes — hero character v3",
      location: "assets://characters/hero-mika/v3",
      version: 3,
      createdAt: now - 9 * 24 * 60 * 60_000,
      sizeBytes: 184_320_000,
    },
    {
      id: "asset-prop-obsidian-key",
      kind: "asset",
      label: "Obsidian key — hero prop v2",
      location: "assets://props/obsidian-key/v2",
      version: 2,
      createdAt: now - 8 * 24 * 60 * 60_000,
      sizeBytes: 96_400_000,
    },
    {
      id: "asset-env-ceres-station",
      kind: "asset",
      label: "Ceres Station — environment set v1",
      location: "assets://environments/ceres-station/v1",
      version: 1,
      createdAt: now - 11 * 24 * 60 * 60_000,
      sizeBytes: 1_480_000_000,
    },
    {
      id: "asset-model-ceres-cockpit",
      kind: "asset",
      label: "Ceres cockpit — set model v4",
      location: "assets://models/ceres-cockpit/v4",
      version: 4,
      createdAt: now - 7 * 24 * 60 * 60_000,
      sizeBytes: 742_000_000,
    },
    {
      id: "asset-mat-glass-hud",
      kind: "asset",
      label: "Canopy HUD glass — material v2",
      location: "assets://materials/glass-hud/v2",
      version: 2,
      createdAt: now - 6 * 24 * 60 * 60_000,
      sizeBytes: 12_800_000,
    },
    {
      id: "asset-tex-hull-panel",
      kind: "asset",
      label: "Hull panel — texture set v3",
      location: "assets://textures/hull-panel/v3",
      version: 3,
      createdAt: now - 5 * 24 * 60 * 60_000,
      sizeBytes: 268_000_000,
    },
    {
      id: "render-otr-e1-shot-001-t3",
      kind: "render",
      label: "Shot 001 — take 3 (EXR sequence)",
      location: "renders/otr-e1/shot-001/t3",
      version: 3,
      createdAt: now - 90 * 60_000,
      sizeBytes: 2_400_000_000,
    },
    {
      id: "render-otr-e1-shot-006-t2",
      kind: "render",
      label: "Shot 006 — take 2 (EXR sequence)",
      location: "renders/otr-e1/shot-006/t2",
      version: 2,
      createdAt: now - 50 * 60_000,
      sizeBytes: 1_900_000_000,
    },
  ];
}

function buildUnstartedArtifacts(now: number): StageArtifact[] {
  return [
    {
      id: "asset-img-storyboard-014",
      kind: "asset",
      label: "Storyboard 014 — tide gate reveal v1",
      location: "assets://images/storyboard-014/v1",
      version: 1,
      createdAt: now - 4 * 24 * 60 * 60_000,
      sizeBytes: 8_400_000,
    },
    {
      id: "asset-vid-shot-042-take3",
      kind: "asset",
      label: "Shot 042 take 3 — reference clip v1",
      location: "assets://video/shot-042-take3/v1",
      version: 1,
      createdAt: now - 4 * 24 * 60 * 60_000,
      sizeBytes: 640_000_000,
    },
    {
      id: "asset-aud-score-orbital",
      kind: "asset",
      label: "Orbital Tide — score master v1",
      location: "assets://audio/score-orbital/v1",
      version: 1,
      createdAt: now - 3 * 24 * 60 * 60_000,
      sizeBytes: 312_000_000,
    },
  ];
}

/* ------------------------------------------------------------------ guards -- */

function requireFilm(filmId: string): void {
  if (!FILM_IDS.includes(filmId)) {
    throw new AppError({ code: "NOT_FOUND", message: `film \`${filmId}\` does not exist`, retryable: false });
  }
}

function clone<T>(value: T): T {
  return structuredClone(value);
}
