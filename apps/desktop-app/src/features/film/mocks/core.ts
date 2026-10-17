/**
 * Film core fixtures and handlers — test-only.
 * Owner: film core (pipeline/story/script/storyboard/characters).
 *
 * Imported only by `test-only.ts` (which `src/test/mocks.ts` calls); the
 * production bootstrap stopped registering film mocks when the 18 `film_*`
 * commands became real (desktop/03-film-core).
 *
 * Production tabs (assets tab, scenes, shots, shooting, edit, review) are
 * owned by the production branch and registered from `production.ts`; this
 * file never registers them.
 */
import { AppError } from "../../../shared/types/common";
import type {
  ArtifactKind,
  Character,
  CreateFilmRequest,
  FilmIdQuery,
  FilmProject,
  FilmProjectSummary,
  PipelineOperation,
  PipelineStage,
  PipelineUpdateQuery,
  ScriptDoc,
  ScriptSaveQuery,
  StageArtifact,
  StageDetail,
  StageKey,
  StageQuery,
  StoryDoc,
  StorySaveQuery,
  StoryboardPanel,
} from "../../../shared/types/film";
import { registerMockHandler, scenarioList } from "../../../shared/ipc/mock";
import { DirectorAgentRegistry } from "../state";

interface FilmCoreState {
  films: FilmProject[];
  pipelines: Record<string, PipelineStage[]>;
  stories: Record<string, StoryDoc>;
  scripts: Record<string, ScriptDoc>;
  boards: Record<string, StoryboardPanel[]>;
  characters: Record<string, Character[]>;
}

const STAGE_DEFS: { key: StageKey; label: string; agentId: string | null }[] = [
  { key: "idea", label: "Idea", agentId: "sub-writer" },
  { key: "story", label: "Story", agentId: "sub-writer" },
  { key: "script", label: "Script", agentId: "sub-writer" },
  { key: "storyboard", label: "Storyboard", agentId: "sub-storyboard" },
  { key: "assets", label: "Assets", agentId: "sub-asset" },
  { key: "scene_setup", label: "Scene setup", agentId: "sub-unreal" },
  { key: "character_acting", label: "Character acting", agentId: "sub-unreal" },
  { key: "lighting", label: "Lighting", agentId: null },
  { key: "camera", label: "Camera", agentId: null },
  { key: "shooting", label: "Shooting", agentId: null },
  { key: "audio", label: "Audio", agentId: null },
  { key: "edit", label: "Edit", agentId: null },
  { key: "review", label: "Review", agentId: null },
  { key: "final", label: "Final", agentId: null },
];

const STAGE_LABELS: Record<string, string> = Object.fromEntries(
  STAGE_DEFS.map((definition) => [definition.key, definition.label]),
);

const ARTIFACT_KINDS: Record<string, ArtifactKind> = {
  story: "story",
  script: "script",
  storyboard: "storyboard",
  assets: "asset",
  scene_setup: "render",
  shooting: "render",
  audio: "audio",
  edit: "timeline",
  final: "render",
};

let state: FilmCoreState = buildFixtures();
let customStageSeq = 0;

export function registerFilmCoreMocks(): void {
  state = buildFixtures();
  customStageSeq = 0;

  registerMockHandler("film_projects_list", async () =>
    scenarioList(state.films.map(toSummary)),
  );

  registerMockHandler("film_project_get", async (raw) => {
    const { filmId } = (raw as { query: FilmIdQuery }).query;
    return structuredClone(requireFilm(filmId));
  });

  registerMockHandler("film_project_create", async (raw) => {
    const request = (raw as { query: CreateFilmRequest }).query;
    const now = Date.now();
    const id = `film-custom-${now.toString(36)}`;
    const pipeline = buildPipeline(id, { done: [], running: null });
    state.pipelines[id] = pipeline;
    const film: FilmProject = {
      id,
      title: request.title,
      episode: request.episode ?? null,
      posterUrl: null,
      durationTargetSec: request.durationTargetSec ?? 900,
      currentStage: "idea",
      progressPct: 0,
      directorAgent: null,
      agentCount: 0,
      sceneCount: 0,
      shotCount: 0,
      assetRefCount: 0,
      renderStatus: "idle",
      editStatus: "idle",
      updatedAt: now,
      createdAt: now,
      description: request.description ?? "",
      stageCount: pipeline.length,
      doneStageCount: 0,
    };
    state.films.push(film);
    state.stories[id] = { logline: "", synopsis: "", themes: [], beats: [], updatedAt: now };
    state.scripts[id] = { scenes: [], updatedAt: now };
    state.boards[id] = [];
    state.characters[id] = [];
    return structuredClone(film);
  });

  registerMockHandler("film_pipeline_get", async (raw) => {
    const { filmId } = (raw as { query: FilmIdQuery }).query;
    requireFilm(filmId);
    return scenarioList(state.pipelines[filmId] ?? []).map(cloneStage);
  });

  registerMockHandler("film_pipeline_update", async (raw) => {
    const { filmId, operation } = (raw as { query: PipelineUpdateQuery }).query;
    requireFilm(filmId);
    const current = state.pipelines[filmId] ?? [];
    const next = applyOperation(current, operation);
    state.pipelines[filmId] = next;
    const film = state.films.find((candidate) => candidate.id === filmId);
    if (film) recomputeProject(film, next);
    return structuredClone(next);
  });

  registerMockHandler("film_stage_get", async (raw) => {
    const { filmId, stageId } = (raw as { query: StageQuery }).query;
    const stage = (state.pipelines[filmId] ?? []).find((candidate) => candidate.id === stageId);
    if (!stage) throw notFound(`stage \`${stageId}\` does not exist in \`${filmId}\``);
    const agentEntry = stage.agentId
      ? DirectorAgentRegistry.find((agent) => agent.id === stage.agentId) ?? null
      : null;
    const detail: StageDetail = {
      stage: cloneStage(stage),
      logs: [
        { seq: 1, at: stage.updatedAt - 120_000, level: "info", message: `${stage.label} stage entered ${stage.state}` },
        { seq: 2, at: stage.updatedAt - 60_000, level: "info", message: `agent ${stage.agentName ?? "unassigned"} reported progress` },
        { seq: 3, at: stage.updatedAt, level: "info", message: `${stage.label} is ${stage.state.toLowerCase()}` },
      ],
      agent: agentEntry ? { ...agentEntry, state: stage.state } : null,
    };
    return detail;
  });

  registerMockHandler("film_story_get", async (raw) => {
    const { filmId } = (raw as { query: FilmIdQuery }).query;
    requireStory(filmId);
    return structuredClone(state.stories[filmId]);
  });

  registerMockHandler("film_story_save", async (raw) => {
    const { filmId, doc } = (raw as { query: StorySaveQuery }).query;
    requireStory(filmId);
    state.stories[filmId] = structuredClone({ ...doc, updatedAt: Date.now() });
    return structuredClone(state.stories[filmId]);
  });

  registerMockHandler("film_script_get", async (raw) => {
    const { filmId } = (raw as { query: FilmIdQuery }).query;
    requireScript(filmId);
    return structuredClone(state.scripts[filmId]);
  });

  registerMockHandler("film_script_save", async (raw) => {
    const { filmId, doc } = (raw as { query: ScriptSaveQuery }).query;
    requireScript(filmId);
    state.scripts[filmId] = structuredClone({ ...doc, updatedAt: Date.now() });
    return structuredClone(state.scripts[filmId]);
  });

  registerMockHandler("film_storyboard_list", async (raw) => {
    const { filmId } = (raw as { query: FilmIdQuery }).query;
    requireFilm(filmId);
    return scenarioList(state.boards[filmId] ?? []).map(clonePanel);
  });

  registerMockHandler("film_characters_list", async (raw) => {
    const { filmId } = (raw as { query: FilmIdQuery }).query;
    requireFilm(filmId);
    return scenarioList(state.characters[filmId] ?? []).map(cloneCharacter);
  });
}

/* ------------------------------------------------------------- projection -- */

function toSummary(film: FilmProject): FilmProjectSummary {
  return {
    id: film.id,
    title: film.title,
    episode: film.episode,
    posterUrl: film.posterUrl,
    durationTargetSec: film.durationTargetSec,
    currentStage: film.currentStage,
    progressPct: film.progressPct,
    directorAgent: film.directorAgent,
    agentCount: film.agentCount,
    sceneCount: film.sceneCount,
    shotCount: film.shotCount,
    assetRefCount: film.assetRefCount,
    renderStatus: film.renderStatus,
    editStatus: film.editStatus,
    updatedAt: film.updatedAt,
  };
}

function recomputeProject(film: FilmProject, stages: PipelineStage[]): void {
  const now = Date.now();
  const done = stages.filter((stage) => stage.state === "DONE").length;
  const active = stages.find((stage) => stage.state === "RUNNING" || stage.state === "REVIEW");
  const ready = stages.find((stage) => stage.state === "READY");
  const lastDone = [...stages].reverse().find((stage) => stage.state === "DONE");
  film.stageCount = stages.length;
  film.doneStageCount = done;
  film.progressPct = stages.length > 0 ? Math.round((done / stages.length) * 100) : 0;
  film.currentStage = active?.key ?? ready?.key ?? lastDone?.key ?? stages[0]?.key ?? "idea";
  film.updatedAt = now;
}

/* ------------------------------------------------------------- operations -- */

function applyOperation(stages: PipelineStage[], operation: PipelineOperation): PipelineStage[] {
  switch (operation.kind) {
    case "add": {
      customStageSeq += 1;
      const index = operation.afterId
        ? stages.findIndex((stage) => stage.id === operation.afterId)
        : -1;
      const after = index >= 0 ? stages[index] : undefined;
      const now = Date.now();
      const added: PipelineStage = {
        id: `stage-custom-${customStageSeq}`,
        key: operation.stage.key,
        label: operation.stage.label,
        state: "PENDING",
        agentId: null,
        agentName: null,
        dependencies: after ? [String(after.key)] : [],
        inputs: [],
        outputs: [],
        retryCount: 0,
        review: { status: "none", reviewer: null, note: null, at: null },
        updatedAt: now,
      };
      const next = [...stages];
      next.splice(index + 1, 0, added);
      return next;
    }
    case "remove":
      return stages.filter((stage) => stage.id !== operation.stageId);
    case "reorder": {
      const moving = stages.find((stage) => stage.id === operation.stageId);
      if (!moving) return stages;
      const rest = stages.filter((stage) => stage.id !== operation.stageId);
      const index = operation.afterId
        ? rest.findIndex((stage) => stage.id === operation.afterId)
        : -1;
      rest.splice(index + 1, 0, moving);
      return rest;
    }
    case "assign":
      return stages.map((stage) =>
        stage.id === operation.stageId
          ? {
              ...stage,
              agentId: operation.agentId,
              agentName: operation.agentId
                ? DirectorAgentRegistry.find((agent) => agent.id === operation.agentId)?.name ?? operation.agentId
                : null,
              updatedAt: Date.now(),
            }
          : stage,
      );
    case "retry":
      return stages.map((stage) =>
        stage.id === operation.stageId
          ? { ...stage, retryCount: stage.retryCount + 1, state: "RUNNING", updatedAt: Date.now() }
          : stage,
      );
    case "request_revision":
      return stages.map((stage) =>
        stage.id === operation.stageId
          ? {
              ...stage,
              review: {
                status: "revision_requested",
                reviewer: "Film Director",
                note: operation.note,
                at: Date.now(),
              },
              updatedAt: Date.now(),
            }
          : stage,
      );
    case "advance":
      return stages.map((stage) => (stage.id === operation.stageId ? advanceStage(stage) : stage));
    default:
      return stages;
  }
}

function advanceStage(stage: PipelineStage): PipelineStage {
  const now = Date.now();
  const base: PipelineStage = { ...stage, updatedAt: now };
  switch (stage.state) {
    case "PENDING":
      return { ...base, state: "READY" };
    case "READY":
      return { ...base, state: "RUNNING" };
    case "RUNNING":
      return {
        ...base,
        state: "REVIEW",
        review: { status: "requested", reviewer: "Film Director", note: null, at: now },
      };
    case "REVIEW": {
      const done: PipelineStage = {
        ...base,
        state: "DONE",
        review: { status: "approved", reviewer: "Film Director", note: stage.review.note, at: now },
      };
      if (done.outputs.length === 0) {
        done.outputs = [outputArtifact("advance", String(done.key), now)];
      }
      return done;
    }
    case "FAILED":
      return { ...base, state: "RUNNING" };
    case "SKIPPED":
      return { ...base, state: "PENDING" };
    case "DONE":
    default:
      return base;
  }
}

/* --------------------------------------------------------------- fixtures -- */

function buildFixtures(): FilmCoreState {
  const now = Date.now();

  const pipeline1 = buildPipeline("otr-e1", { done: ["story", "script", "storyboard", "assets"], running: "scene_setup" });
  configureStage(pipeline1, "scene_setup", (stage) => {
    stage.retryCount = 1;
    stage.review = {
      status: "revision_requested",
      reviewer: "Film Director",
      note: "Continuity on the airlock hatch: the key must stay visible in frame.",
      at: now - 8 * 60_000,
    };
  });
  configureStage(pipeline1, "story", (stage) => {
    stage.review = { status: "approved", reviewer: "Film Director", note: null, at: now - 3 * 60 * 60_000 };
  });

  const pipeline2 = buildPipeline("otr-e2", { done: [], running: null });

  const film1: FilmProject = {
    id: "film-otr-001",
    title: "Orbital Tide — Episode 1",
    episode: "S1E1",
    posterUrl: null,
    durationTargetSec: 22 * 60,
    currentStage: "scene_setup",
    progressPct: Math.round((pipeline1.filter((stage) => stage.state === "DONE").length / pipeline1.length) * 100),
    directorAgent: "Film Director",
    agentCount: 4,
    sceneCount: 3,
    shotCount: 9,
    assetRefCount: 12,
    renderStatus: "idle",
    editStatus: "idle",
    updatedAt: now - 45 * 60_000,
    createdAt: now - 12 * 24 * 60 * 60_000,
    description:
      "The salvage crew of Ceres Station wakes a dormant tide gate and has one orbit to stop it flooding the colonies.",
    stageCount: pipeline1.length,
    doneStageCount: pipeline1.filter((stage) => stage.state === "DONE").length,
  };

  const film2: FilmProject = {
    id: "film-otr-002",
    title: "Orbital Tide — Episode 2",
    episode: "S1E2",
    posterUrl: null,
    durationTargetSec: 23 * 60,
    currentStage: "idea",
    progressPct: 0,
    directorAgent: null,
    agentCount: 2,
    sceneCount: 0,
    shotCount: 0,
    assetRefCount: 3,
    renderStatus: "idle",
    editStatus: "idle",
    updatedAt: now - 3 * 60 * 60_000,
    createdAt: now - 5 * 24 * 60 * 60_000,
    description: "The tide returns, and Ceres Station is no longer the only thing listening.",
    stageCount: pipeline2.length,
    doneStageCount: 0,
  };

  return {
    films: [film1, film2],
    pipelines: { "film-otr-001": pipeline1, "film-otr-002": pipeline2 },
    stories: {
      "film-otr-001": buildStory(now),
      "film-otr-002": {
        logline: "The tide returns, and Ceres Station is no longer the only thing listening.",
        synopsis: "",
        themes: ["Entropy"],
        beats: [],
        updatedAt: now - 3 * 60 * 60_000,
      },
    },
    scripts: { "film-otr-001": buildScript(now), "film-otr-002": { scenes: [], updatedAt: now } },
    boards: { "film-otr-001": buildBoards(), "film-otr-002": [] },
    characters: { "film-otr-001": buildCharacters(), "film-otr-002": buildCharacters() },
  };
}

function buildPipeline(
  prefix: string,
  options: { done: StageKey[]; running: StageKey | null },
): PipelineStage[] {
  const now = Date.now();
  return STAGE_DEFS.map((definition, index) => {
    const previous = index > 0 ? STAGE_DEFS[index - 1] : undefined;
    const isDone = options.done.includes(definition.key);
    const isRunning = definition.key === options.running;
    const inputs =
      previous && options.done.includes(previous.key)
        ? [outputArtifact(prefix, String(previous.key), now)]
        : [];
    return {
      id: `stage-${prefix}-${definition.key}`,
      key: definition.key,
      label: definition.label,
      state: isDone ? "DONE" : isRunning ? "RUNNING" : "PENDING",
      agentId: definition.agentId,
      agentName: definition.agentId
        ? DirectorAgentRegistry.find((agent) => agent.id === definition.agentId)?.name ?? definition.agentId
        : null,
      dependencies: previous ? [String(previous.key)] : [],
      inputs,
      outputs: isDone ? [outputArtifact(prefix, String(definition.key), now)] : [],
      retryCount: 0,
      review: { status: "none", reviewer: null, note: null, at: null },
      updatedAt: isDone ? now - (index + 1) * 45 * 60_000 : now - 6 * 60_000,
    };
  });
}

function outputArtifact(prefix: string, key: string, now: number): StageArtifact {
  const kind = ARTIFACT_KINDS[key] ?? "doc";
  return {
    id: `artifact-${prefix}-${key}-v1`,
    kind,
    label: `${STAGE_LABELS[key] ?? key} v1`,
    location: `mock://films/${prefix}/${key}/v1`,
    version: 1,
    createdAt: now - 90 * 60_000,
    sizeBytes: kind === "storyboard" ? 4_800_000 : kind === "render" ? 1_200_000_000 : 128_000,
  };
}

function configureStage(stages: PipelineStage[], key: StageKey, configure: (stage: PipelineStage) => void): void {
  const stage = stages.find((candidate) => candidate.key === key);
  if (stage) configure(stage);
}

function buildStory(now: number): StoryDoc {
  return {
    logline:
      "A salvage crew wakes a dormant tide gate beneath Ceres Station and has one orbit to stop it flooding the colonies.",
    synopsis:
      "A routine ice survey turns into a countdown when the station's tide gate answers a key nobody should have. " +
      "Mika Reyes wants to close the gate; Commander Voss wants to abandon the station; TYCHO wants both of them to " +
      "listen to what is on the other side. One orbit later, the tide is released.",
    themes: ["Trust", "Sacrifice", "First contact", "Entropy"],
    beats: [
      {
        id: "beat-otr-e1-01",
        at: now - 6 * 60 * 60_000,
        title: "Cold open — the drift",
        text: "A salvage drone drifts past Ceres Station, its lights flickering in the tide gate's silent rhythm.",
        state: "approved",
      },
      {
        id: "beat-otr-e1-02",
        at: now - 5.5 * 60 * 60_000,
        title: "Ceres wakes",
        text: "Mika's shift starts with a pressure anomaly the station refuses to explain.",
        state: "approved",
      },
      {
        id: "beat-otr-e1-03",
        at: now - 5 * 60 * 60_000,
        title: "The obsidian key",
        text: "Voss reveals the key recovered from the last survey — and the station begins to remember.",
        state: "approved",
      },
      {
        id: "beat-otr-e1-04",
        at: now - 4.5 * 60 * 60_000,
        title: "Voss chooses the station",
        text: "Voss orders an evacuation, then stays behind to keep the station's heart beating.",
        state: "approved",
      },
      {
        id: "beat-otr-e1-05",
        at: now - 4 * 60 * 60_000,
        title: "Airlock countdown",
        text: "Mika crosses the frozen walkway as the tide gate cycles for the last time.",
        state: "draft",
      },
      {
        id: "beat-otr-e1-06",
        at: now - 3.5 * 60 * 60_000,
        title: "Tide released",
        text: "The gate opens. What comes through is not water, and it is not hostile — yet.",
        state: "draft",
      },
    ],
    updatedAt: now - 2 * 60 * 60_000,
  };
}

function buildScript(now: number): ScriptDoc {
  return {
    scenes: [
      {
        id: "scene-otr-e1-001",
        heading: "INT. CERES STATION — COCKPIT — NIGHT",
        description:
          "Frost creeps across the canopy. Mika floats between consoles while the station hums a tone nobody asked for.",
        updatedAt: now - 4 * 60 * 60_000,
        lines: [
          { id: "line-001", speaker: "MIKA", parenthetical: "V.O.", text: "Tide gate cycle is… wrong." },
          { id: "line-002", speaker: "MIKA", parenthetical: null, text: "TYCHO, run it again." },
          { id: "line-003", speaker: "TYCHO", parenthetical: null, text: "The gate reports a pressure differential of eleven atmospheres." },
          { id: "line-004", speaker: "VOSS", parenthetical: null, text: "That's not a reading. That's a countdown." },
          { id: "line-005", speaker: "MIKA", parenthetical: "quiet", text: "How long?" },
          { id: "line-006", speaker: "TYCHO", parenthetical: null, text: "Ninety-four minutes until the hull vents into the colony ring." },
          { id: "line-007", speaker: "VOSS", parenthetical: null, text: "Wake the crew." },
          { id: "line-008", speaker: "MIKA", parenthetical: null, text: "No. We wake the key." },
          { id: "line-009", speaker: "VOSS", parenthetical: null, text: "Mika—" },
        ],
      },
      {
        id: "scene-otr-e1-002",
        heading: "EXT. CERES STATION — HULL WALKWAY — NIGHT",
        description:
          "A catwalk of ice strung over the gas giant's terminator. The station's shadow swallows the horizon.",
        updatedAt: now - 3.5 * 60 * 60_000,
        lines: [
          { id: "line-010", speaker: "OKAFOR", parenthetical: null, text: "The walkway is ice. Pick your steps." },
          { id: "line-011", speaker: "MIKA", parenthetical: null, text: "I see it. The hatch is breathing." },
          { id: "line-012", speaker: "PARK", parenthetical: null, text: "That's… normal, right?" },
          { id: "line-013", speaker: "OKAFOR", parenthetical: null, text: "Nothing about this station is normal tonight." },
          { id: "line-014", speaker: "TYCHO", parenthetical: null, text: "Hull temperature dropping. Twelve degrees and falling." },
          { id: "line-015", speaker: "MIKA", parenthetical: null, text: "Okafor, cut the line. I go alone." },
          { id: "line-016", speaker: "OKAFOR", parenthetical: null, text: "You'll freeze." },
          { id: "line-017", speaker: "MIKA", parenthetical: null, text: "Then I'll freeze quickly." },
        ],
      },
      {
        id: "scene-otr-e1-003",
        heading: "INT. TIDE GATE CHAMBER — CONTINUOUS",
        description:
          "A cathedral of unlit machinery. At its center the obsidian key hovers, warm, and the walls lean in to listen.",
        updatedAt: now - 3 * 60 * 60_000,
        lines: [
          { id: "line-018", speaker: "MIKA", parenthetical: null, text: "The key is here. It's warm." },
          { id: "line-019", speaker: "TYCHO", parenthetical: null, text: "Warning. Gate pressure at critical." },
          { id: "line-020", speaker: "VOSS", parenthetical: "over comms", text: "Mika, the station can't take another cycle." },
          { id: "line-021", speaker: "MIKA", parenthetical: null, text: "Then we give it one." },
          { id: "line-022", speaker: "VOSS", parenthetical: "over comms", text: "That's suicide." },
          { id: "line-023", speaker: "MIKA", parenthetical: null, text: "That's the job." },
          { id: "line-024", speaker: "TYCHO", parenthetical: null, text: "Key accepted. Releasing tide." },
          { id: "line-025", speaker: "MIKA", parenthetical: "V.O.", text: "Log ends. Orbital tide, released." },
        ],
      },
    ],
    updatedAt: now - 3 * 60 * 60_000,
  };
}

function buildBoards(): StoryboardPanel[] {
  const panels: { sceneId: string; shotId: string | null; caption: string; camera: string; notes: string; image: string | null; state: "draft" | "approved" }[] = [
    { sceneId: "scene-otr-e1-001", shotId: "shot-otr-e1-001", caption: "Mika alone in the cockpit", camera: "35mm · slow dolly in", notes: "HUD glow on the glass", image: "/mock/storyboards/otr-e1-001.png", state: "approved" },
    { sceneId: "scene-otr-e1-001", shotId: "shot-otr-e1-002", caption: "TYCHO's pressure readout fills the canopy", camera: "24mm · static", notes: "", image: "/mock/storyboards/otr-e1-002.png", state: "approved" },
    { sceneId: "scene-otr-e1-001", shotId: "shot-otr-e1-003", caption: "Voss at the airlock, backlit", camera: "50mm · handheld", notes: "Keep the station lights flickering", image: "/mock/storyboards/otr-e1-003.png", state: "approved" },
    { sceneId: "scene-otr-e1-002", shotId: "shot-otr-e1-004", caption: "Walkway in ice fog", camera: "18mm · crane down", notes: "", image: "/mock/storyboards/otr-e1-004.png", state: "approved" },
    { sceneId: "scene-otr-e1-002", shotId: "shot-otr-e1-005", caption: "Okafor cuts the tether", camera: "85mm · static", notes: "Frost on the lens", image: "/mock/storyboards/otr-e1-005.png", state: "approved" },
    { sceneId: "scene-otr-e1-003", shotId: "shot-otr-e1-006", caption: "The obsidian key wakes", camera: "50mm · orbit", notes: "Key glow is the only light source", image: "/mock/storyboards/otr-e1-006.png", state: "approved" },
    { sceneId: "scene-otr-e1-003", shotId: "shot-otr-e1-007", caption: "Mika against the tide gate", camera: "35mm · dolly in", notes: "Revision: silhouette before the gate opens", image: null, state: "draft" },
    { sceneId: "scene-otr-e1-003", shotId: "shot-otr-e1-008", caption: "Tide released, station floods with light", camera: "24mm · crane up", notes: "", image: null, state: "draft" },
  ];
  return panels.map((panel, index) => ({
    id: `panel-otr-e1-${String(index + 1).padStart(3, "0")}`,
    sceneId: panel.sceneId,
    shotId: panel.shotId,
    index: index + 1,
    caption: panel.caption,
    camera: panel.camera,
    notes: panel.notes,
    imageUrl: panel.image,
    state: panel.state,
  }));
}

function buildCharacters(): Character[] {
  return [
    {
      id: "char-mika",
      name: "Mika Reyes",
      role: "lead",
      description:
        "Salvage pilot turned station engineer. Keeps the crew alive by refusing to leave anything behind.",
      assetId: "asset-hero-mika",
      thumbnailUrl: "/mock/characters/mika.png",
      voice: "Nova-1 (EN, female)",
      scenes: ["Cockpit Wake", "Hull Walkway", "Tide Gate"],
    },
    {
      id: "char-voss",
      name: "Elias Voss",
      role: "lead",
      description: "Station commander. Would rather lose the station than the people inside it.",
      assetId: null,
      thumbnailUrl: null,
      voice: "Atlas-3 (EN, male)",
      scenes: ["Cockpit Wake", "Tide Gate"],
    },
    {
      id: "char-tycho",
      name: "TYCHO",
      role: "supporting",
      description: "The station's decision core. Speaks in telemetry and occasionally in warnings.",
      assetId: null,
      thumbnailUrl: null,
      voice: "Synthetic-7",
      scenes: ["Cockpit Wake", "Tide Gate"],
    },
    {
      id: "char-okafor",
      name: "Dr. Selin Okafor",
      role: "supporting",
      description: "Xenogeologist. Believes the tide gate is not a machine but a door.",
      assetId: null,
      thumbnailUrl: null,
      voice: "Lyra-2 (EN, female)",
      scenes: ["Hull Walkway"],
    },
    {
      id: "char-park",
      name: "Ensign Juno Park",
      role: "extra",
      description: "Junior deck officer on her first deep-system rotation.",
      assetId: null,
      thumbnailUrl: null,
      voice: "Nova-4 (EN, neutral)",
      scenes: ["Hull Walkway"],
    },
  ];
}

/* ----------------------------------------------------------------- clones -- */

function cloneStage(stage: PipelineStage): PipelineStage {
  return structuredClone(stage);
}

function clonePanel(panel: StoryboardPanel): StoryboardPanel {
  return structuredClone(panel);
}

function cloneCharacter(character: Character): Character {
  return structuredClone(character);
}

/* ------------------------------------------------------------------ guards -- */

function requireFilm(filmId: string): FilmProject {
  const film = state.films.find((candidate) => candidate.id === filmId);
  if (!film) throw notFound(`film \`${filmId}\` does not exist`);
  return film;
}

function requireStory(filmId: string): StoryDoc {
  requireFilm(filmId);
  const story = state.stories[filmId];
  if (!story) throw notFound(`story for \`${filmId}\` does not exist`);
  return story;
}

function requireScript(filmId: string): ScriptDoc {
  requireFilm(filmId);
  const script = state.scripts[filmId];
  if (!script) throw notFound(`script for \`${filmId}\` does not exist`);
  return script;
}

function notFound(message: string): AppError {
  return new AppError({ code: "NOT_FOUND", message, retryable: false });
}
