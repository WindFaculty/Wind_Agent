/**
 * `features/film` domain contract.
 *
 * The pipeline is a list of stages, not an enum: the Director may add, remove
 * or reorder stages per project (`wind_agent_v1.md` section 29). `StageKey`
 * carries the well-known keys for the default pipeline but `string` stays in
 * the union so a custom stage is representable.
 *
 * Backend branches: core `desktop/03-film-core`, then Wave B.
 */

export type StageKey =
  | "idea"
  | "story"
  | "script"
  | "storyboard"
  | "assets"
  | "scene_setup"
  | "character_acting"
  | "lighting"
  | "camera"
  | "shooting"
  | "audio"
  | "edit"
  | "review"
  | "final"
  | (string & {});

export type PipelineStageState =
  | "PENDING"
  | "READY"
  | "RUNNING"
  | "REVIEW"
  | "DONE"
  | "FAILED"
  | "SKIPPED";

export type ReviewStateName = "none" | "requested" | "approved" | "revision_requested";

export interface ReviewState {
  status: ReviewStateName;
  reviewer: string | null;
  note: string | null;
  at: number | null;
}

export type ArtifactKind =
  | "story"
  | "script"
  | "storyboard"
  | "asset"
  | "render"
  | "audio"
  | "timeline"
  | "doc"
  | "other";

export interface StageArtifact {
  id: string;
  kind: ArtifactKind;
  label: string;
  location: string;
  version: number;
  createdAt: number;
  sizeBytes: number | null;
}

export interface PipelineStage {
  id: string;
  key: StageKey;
  label: string;
  state: PipelineStageState;
  agentId: string | null;
  agentName: string | null;
  dependencies: string[];
  inputs: StageArtifact[];
  outputs: StageArtifact[];
  retryCount: number;
  review: ReviewState;
  updatedAt: number;
}

export type PipelineOperation =
  | { kind: "add"; afterId: string | null; stage: { key: StageKey; label: string } }
  | { kind: "remove"; stageId: string }
  | { kind: "reorder"; stageId: string; afterId: string | null }
  | { kind: "assign"; stageId: string; agentId: string | null }
  | { kind: "retry"; stageId: string }
  | { kind: "request_revision"; stageId: string; note: string }
  | { kind: "advance"; stageId: string };

export interface FilmProjectSummary {
  id: string;
  title: string;
  episode: string | null;
  posterUrl: string | null;
  durationTargetSec: number;
  currentStage: StageKey;
  progressPct: number;
  directorAgent: string | null;
  agentCount: number;
  sceneCount: number;
  shotCount: number;
  assetRefCount: number;
  renderStatus: "idle" | "rendering" | "done" | "failed";
  editStatus: "idle" | "editing" | "done" | "failed";
  updatedAt: number;
}

export interface FilmProject extends FilmProjectSummary {
  createdAt: number;
  description: string;
  stageCount: number;
  doneStageCount: number;
}

export interface CreateFilmRequest {
  title: string;
  episode?: string | null;
  durationTargetSec?: number;
  description?: string;
}

export interface StoryBeat {
  id: string;
  at: number;
  title: string;
  text: string;
  state: "draft" | "approved";
}

export interface StoryDoc {
  logline: string;
  synopsis: string;
  themes: string[];
  beats: StoryBeat[];
  updatedAt: number;
}

export interface ScriptLine {
  id: string;
  speaker: string;
  parenthetical: string | null;
  text: string;
}

export interface ScriptScene {
  id: string;
  heading: string;
  description: string;
  lines: ScriptLine[];
  updatedAt: number;
}

export interface ScriptDoc {
  scenes: ScriptScene[];
  updatedAt: number;
}

export interface StoryboardPanel {
  id: string;
  sceneId: string;
  shotId: string | null;
  index: number;
  caption: string;
  camera: string;
  notes: string;
  imageUrl: string | null;
  state: "draft" | "approved";
}

export interface Character {
  id: string;
  name: string;
  role: "lead" | "supporting" | "extra";
  description: string;
  assetId: string | null;
  thumbnailUrl: string | null;
  voice: string | null;
  scenes: string[];
}

export interface Scene {
  id: string;
  index: number;
  slug: string;
  title: string;
  description: string;
  location: string;
  timeOfDay: string;
  shots: number;
  status: "planned" | "ready" | "shooting" | "done";
  assetIds: string[];
  thumbnailUrl: string | null;
}

export type CameraMove = "static" | "pan" | "tilt" | "dolly" | "crane" | "handheld" | "orbit";

export interface ShotCamera {
  move: CameraMove;
  lensMm: number;
  frameRate: number;
  resolution: string;
  angle: string;
}

export type ShotStatus = "planned" | "ready" | "rendering" | "rendered" | "failed";

export interface Shot {
  id: string;
  sceneId: string;
  index: number;
  label: string;
  description: string;
  camera: ShotCamera;
  durationSec: number;
  takeCount: number;
  selectedTake: number | null;
  status: ShotStatus;
  renderUrl: string | null;
  previewUrl: string | null;
  characterIds: string[];
  environmentAssetId: string | null;
  lightingPreset: string | null;
}

export interface ShootingView {
  renderEngine: "unreal" | "blender" | "none";
  engineStatus: "available" | "unavailable" | "unknown";
  engineMessage: string | null;
  renderQueue: {
    shotId: string;
    label: string;
    progressPct: number;
    state: "queued" | "rendering" | "done" | "failed";
    startedAt: number;
  }[];
  takes: { shotId: string; take: number; at: number; ok: boolean; note: string | null }[];
}

export type EditTool = "davinci" | "internal" | "none";

export interface TimelineClip {
  id: string;
  label: string;
  startSec: number;
  durationSec: number;
  shotId: string | null;
}

export interface TimelineTrack {
  id: string;
  label: string;
  kind: "video" | "audio" | "music" | "voice" | "subtitle";
  clips: TimelineClip[];
}

export interface EditView {
  tool: EditTool;
  toolStatus: "available" | "unavailable" | "unknown";
  toolMessage: string | null;
  timeline: TimelineTrack[];
  transitions: { id: string; label: string; atSec: number }[];
  colorStatus: "not_started" | "in_progress" | "done";
  subtitles: { id: string; language: string; lines: number; done: boolean }[];
  renderJob: { state: "idle" | "rendering" | "done" | "failed"; progressPct: number; outputLocation: string | null } | null;
}

export interface ReviewItem {
  id: string;
  label: string;
  stageKey: StageKey;
  state: "open" | "resolved" | "changes_requested";
  note: string | null;
}

export interface ReviewView {
  status: "not_started" | "in_review" | "changes_requested" | "approved";
  reviewers: { name: string; role: string; state: "pending" | "approved" | "changes_requested"; note: string | null }[];
  items: ReviewItem[];
  updatedAt: number;
}

export interface StageDetail {
  stage: PipelineStage;
  logs: { seq: number; at: number; level: "info" | "warn" | "error"; message: string }[];
  agent: { id: string; name: string; role: string; state: string } | null;
}

export interface FilmIdQuery {
  filmId: string;
}

export interface StageQuery {
  filmId: string;
  stageId: string;
}

export interface ShotsQuery {
  filmId: string;
  sceneId?: string;
}

export interface ArtifactsQuery {
  filmId: string;
  stageId?: string;
}

export interface StorySaveQuery {
  filmId: string;
  doc: StoryDoc;
}

export interface ScriptSaveQuery {
  filmId: string;
  doc: ScriptDoc;
}

export interface PipelineUpdateQuery {
  filmId: string;
  operation: PipelineOperation;
}
