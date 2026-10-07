/**
 * Asset fixtures. Canon ids come from `docs/desktop/OWNERSHIP.md` section 3 so
 * the library tells the same story as Overview, Film and Projects; the extra
 * five give the grid density across every type.
 *
 * Sizes and durations the backend cannot know are `null` — the UI renders
 * "unknown", never `0`.
 */
import type {
  AssetDetail,
  AssetFormat,
  AssetSummary,
  AssetType,
  AssetUsage,
  AssetVersion,
} from "../../../shared/types/assets";

export interface AssetMockStore {
  assets: AssetDetail[];
  usage: Record<string, AssetUsage[]>;
  versions: Record<string, AssetVersion[]>;
  sequence: number;
}

const HOUR = 3_600_000;
const DAY = 24 * HOUR;

/** Deterministic sha256-looking digest for fixtures. */
export function hash64(seed: string): string {
  let x = 2166136261 >>> 0;
  for (let index = 0; index < seed.length; index += 1) {
    x ^= seed.charCodeAt(index);
    x = Math.imul(x, 16777619) >>> 0;
  }
  let out = "";
  for (let index = 0; index < 64; index += 1) {
    x ^= (x << 13) >>> 0;
    x >>>= 0;
    x ^= x >>> 17;
    x ^= (x << 5) >>> 0;
    x >>>= 0;
    out += "0123456789abcdef".charAt(x & 15);
  }
  return out;
}

interface AssetSeed {
  id: string;
  name: string;
  type: AssetType;
  tags: string[];
  version: number;
  sizeBytes: number | null;
  updatedHoursAgo: number;
  location: string;
  mimeType: string;
  dimensions?: { width: number; height: number };
  durationSec?: number;
  metadata: Record<string, string>;
  usage: AssetUsage[];
  notes?: Record<number, string>;
}

const ASSET_ROOT = String.raw`D:\code_ca_nhan\some-project\assets`;

function film(id: string, name: string, version: number, pinned = true): AssetUsage {
  return { kind: "film", id, name, version, pinned };
}

const SEEDS: AssetSeed[] = [
  {
    id: "asset-hero-mika",
    name: "Mika (Hero)",
    type: "character",
    tags: ["hero", "season-1", "unreal"],
    version: 4,
    sizeBytes: 48_234_496,
    updatedHoursAgo: 2,
    location: `${ASSET_ROOT}\\characters\\mika\\mika_base_v4.fbx`,
    mimeType: "model/fbx",
    metadata: { rig: "UE5 Manny + blendshapes", polycount: "182400", textures: "4× 4K PBR", source: "Blender 4.2" },
    usage: [
      film("film-otr-001", "Orbital Tide — Episode 1", 3),
      film("film-otr-002", "Orbital Tide — Episode 2", 4),
    ],
    notes: { 1: "initial sculpt", 2: "retopo pass", 3: "UE5 rig + blendshapes", 4: "pinned handoff for Episode 2" },
  },
  {
    id: "asset-prop-obsidian-key",
    name: "Obsidian Key",
    type: "prop",
    tags: ["prop", "hero-prop", "season-1"],
    version: 2,
    sizeBytes: 12_582_912,
    updatedHoursAgo: 5,
    location: `${ASSET_ROOT}\\props\\obsidian-key\\obsidian_key_v2.fbx`,
    mimeType: "model/fbx",
    metadata: { polycount: "18400", material: "mi_obsidian_black" },
    usage: [film("film-otr-001", "Orbital Tide — Episode 1", 2)],
    notes: { 2: "emissive edge pass" },
  },
  {
    id: "asset-env-ceres-station",
    name: "Ceres Station — Docking Bay",
    type: "environment",
    tags: ["environment", "ceres", "interior"],
    version: 5,
    sizeBytes: 1_610_612_736,
    updatedHoursAgo: 26,
    location: `${ASSET_ROOT}\\environments\\ceres-station\\docking_bay_v5.umap`,
    mimeType: "application/octet-stream",
    metadata: { engine: "Unreal 5.4", streaming: "World Partition", lighting: "Lumen + baked mix" },
    usage: [
      film("film-otr-001", "Orbital Tide — Episode 1", 5),
      film("film-otr-002", "Orbital Tide — Episode 2", 4),
    ],
    notes: { 5: "Episode 2 relight" },
  },
  {
    id: "asset-model-ceres-cockpit",
    name: "Ceres Cockpit Model",
    type: "model3d",
    tags: ["model3d", "cockpit", "ceres"],
    version: 3,
    sizeBytes: 268_435_456,
    updatedHoursAgo: 8,
    location: `${ASSET_ROOT}\\models\\ceres-cockpit\\cockpit_v3.fbx`,
    mimeType: "model/fbx",
    metadata: { polycount: "96420", lods: "4", collision: "convex hull" },
    usage: [film("film-otr-001", "Orbital Tide — Episode 1", 3)],
    notes: { 3: "LOD + collision pass" },
  },
  {
    id: "asset-mat-glass-hud",
    name: "Glass HUD Material",
    type: "material",
    tags: ["material", "hud", "translucent"],
    version: 5,
    sizeBytes: 2_097_152,
    updatedHoursAgo: 3,
    location: `${ASSET_ROOT}\\materials\\glass-hud\\mi_glass_hud_v5.uasset`,
    mimeType: "application/octet-stream",
    metadata: { shader: "Translucent Unlit", colorspace: "Linear", blend: "Additive" },
    usage: [
      film("film-otr-001", "Orbital Tide — Episode 1", 4),
      film("film-otr-002", "Orbital Tide — Episode 2", 5),
    ],
    notes: { 4: "Episode 1 pin — chromatic aberration", 5: "Episode 2 retune" },
  },
  {
    id: "asset-tex-hull-panel",
    name: "Hull Panel Texture",
    type: "texture",
    tags: ["texture", "pbr", "hull"],
    version: 3,
    sizeBytes: 71_303_168,
    updatedHoursAgo: 12,
    location: `${ASSET_ROOT}\\textures\\hull-panel\\hull_panel_v3_4k.exr`,
    mimeType: "image/x-exr",
    dimensions: { width: 4096, height: 4096 },
    metadata: { colorspace: "ACEScg", resolution: "4096×4096", channels: "RGBA" },
    usage: [film("film-otr-001", "Orbital Tide — Episode 1", 3)],
    notes: { 3: "micro-scratch detail pass" },
  },
  {
    id: "asset-img-storyboard-014",
    name: "Storyboard Panel 014",
    type: "image",
    tags: ["storyboard", "episode-1", "panel-014"],
    version: 2,
    sizeBytes: 4_194_304,
    updatedHoursAgo: 30,
    location: `${ASSET_ROOT}\\storyboards\\episode-1\\panel-014_v2.png`,
    mimeType: "image/png",
    dimensions: { width: 1920, height: 1080 },
    metadata: { artist: "Storyboard Agent", colorspace: "sRGB" },
    usage: [film("film-otr-001", "Orbital Tide — Episode 1", 2)],
    notes: { 2: "director notes folded in" },
  },
  {
    id: "asset-vid-shot-042-take3",
    name: "Shot 042 Take 3",
    type: "video",
    tags: ["shot", "episode-1", "plate"],
    version: 3,
    sizeBytes: 3_221_225_472,
    updatedHoursAgo: 4,
    location: `${ASSET_ROOT}\\plates\\episode-1\\shot-042\\shot_042_take3_v3.mov`,
    mimeType: "video/quicktime",
    dimensions: { width: 3840, height: 2160 },
    durationSec: 8,
    metadata: { codec: "ProRes 4444", fps: "24", colorspace: "ACEScg" },
    usage: [film("film-otr-001", "Orbital Tide — Episode 1", 3)],
    notes: { 3: "gate weave fixed" },
  },
  {
    id: "asset-aud-score-orbital",
    name: "Orbital Theme — Score Stem",
    type: "audio",
    tags: ["audio", "score", "theme"],
    version: 2,
    sizeBytes: 88_080_384,
    updatedHoursAgo: 20,
    location: `${ASSET_ROOT}\\audio\\score\\orbital_theme_stem_v2.wav`,
    mimeType: "audio/wav",
    durationSec: 452,
    metadata: { samplerate: "48 kHz", bitdepth: "24", channels: "2" },
    usage: [
      film("film-otr-002", "Orbital Tide — Episode 2", 2),
      film("film-otr-001", "Orbital Tide — Episode 1", 1),
    ],
    notes: { 1: "scratch theme", 2: "final mix stem" },
  },
  {
    id: "asset-env-mars-canyon",
    name: "Mars Canyon — Exterior",
    type: "environment",
    tags: ["environment", "mars", "exterior"],
    version: 1,
    sizeBytes: 922_746_880,
    updatedHoursAgo: 74,
    location: `${ASSET_ROOT}\\environments\\mars-canyon\\canyon_v1.umap`,
    mimeType: "application/octet-stream",
    metadata: { engine: "Unreal 5.4", streaming: "World Partition" },
    usage: [],
  },
  {
    id: "asset-prop-nav-console",
    name: "Navigation Console",
    type: "prop",
    tags: ["prop", "console", "ceres"],
    version: 1,
    sizeBytes: 8_388_608,
    updatedHoursAgo: 121,
    location: `${ASSET_ROOT}\\props\\nav-console\\nav_console_v1.fbx`,
    mimeType: "model/fbx",
    metadata: { polycount: "24800" },
    usage: [],
  },
  {
    id: "asset-tex-starfield-cubemap",
    name: "Starfield Cubemap",
    type: "texture",
    tags: ["texture", "space", "cubemap"],
    version: 4,
    sizeBytes: 402_653_184,
    updatedHoursAgo: 24,
    location: `${ASSET_ROOT}\\textures\\starfield\\starfield_v4_cubemap.exr`,
    mimeType: "image/x-exr",
    dimensions: { width: 2048, height: 2048 },
    metadata: { layout: "6 faces", colorspace: "Linear" },
    usage: [],
    notes: { 4: "denoised" },
  },
  {
    id: "asset-model-escape-pod",
    name: "Escape Pod",
    type: "model3d",
    tags: ["model3d", "escape-pod", "season-1"],
    version: 2,
    sizeBytes: 134_217_728,
    updatedHoursAgo: 9,
    location: `${ASSET_ROOT}\\models\\escape-pod\\escape_pod_v2.fbx`,
    mimeType: "model/fbx",
    metadata: { polycount: "41200", lods: "3" },
    usage: [],
    notes: { 2: "panel gaps + decals" },
  },
  {
    id: "asset-aud-foley-steps",
    name: "Foley — Station Footsteps",
    type: "audio",
    tags: ["audio", "foley", "interior"],
    version: 1,
    sizeBytes: 15_728_640,
    updatedHoursAgo: 0.5,
    location: `${ASSET_ROOT}\\audio\\foley\\station_steps_v1.wav`,
    mimeType: "audio/wav",
    durationSec: 74,
    metadata: { samplerate: "48 kHz", channels: "2" },
    usage: [],
  },
  {
    id: "asset-mat-hull-scorch",
    name: "Hull Scorch Decal Material",
    type: "material",
    tags: ["material", "damage", "hull"],
    version: 2,
    sizeBytes: null,
    updatedHoursAgo: 96,
    location: `${ASSET_ROOT}\\materials\\hull-scorch\\mi_hull_scorch_v2.uasset`,
    mimeType: "application/octet-stream",
    metadata: { shader: "Deferred Decal" },
    usage: [],
    notes: { 2: "size not reported by the export step" },
  },
];

function toDetail(seed: AssetSeed, now: number): AssetDetail {
  const updatedAt = now - Math.round(seed.updatedHoursAgo * HOUR);
  const createdAt = updatedAt - 30 * DAY;
  const format: AssetFormat = {
    mimeType: seed.mimeType,
    dimensions: seed.dimensions ?? null,
    durationSec: seed.durationSec ?? null,
  };
  return {
    id: seed.id,
    name: seed.name,
    type: seed.type,
    tags: [...seed.tags],
    version: seed.version,
    previewUrl: null,
    sizeBytes: seed.sizeBytes,
    updatedAt,
    usedByCount: seed.usage.length,
    location: seed.location,
    hash: hash64(seed.id),
    createdAt,
    format,
    metadata: { ...seed.metadata },
    pins: seed.usage.filter((entry) => entry.pinned).map((entry) => ({ consumer: entry.id, version: entry.version })),
  };
}

function toVersions(seed: AssetSeed, detail: AssetDetail): AssetVersion[] {
  const span = Math.max(detail.updatedAt - detail.createdAt, DAY);
  const list: AssetVersion[] = [];
  for (let version = 1; version <= detail.version; version += 1) {
    const at = detail.version === 1 ? detail.updatedAt : detail.createdAt + Math.round((span * (version - 1)) / (detail.version - 1));
    const sizeBytes =
      detail.sizeBytes == null ? null : Math.round(detail.sizeBytes * (0.7 + (0.3 * version) / detail.version));
    list.push({
      version,
      createdAt: at,
      hash: hash64(`${detail.id}:v${version}`),
      sizeBytes,
      note: seed.notes?.[version] ?? (version === detail.version ? "current version" : null),
    });
  }
  return list.reverse();
}

function buildStore(): AssetMockStore {
  const now = Date.now();
  const store: AssetMockStore = { assets: [], usage: {}, versions: {}, sequence: 0 };
  for (const seed of SEEDS) {
    const detail = toDetail(seed, now);
    store.assets.push(detail);
    store.usage[detail.id] = seed.usage.map((entry) => ({ ...entry }));
    store.versions[detail.id] = toVersions(seed, detail);
  }
  return store;
}

let store: AssetMockStore = buildStore();

export function assetFixtures(): AssetMockStore {
  return store;
}

export function resetAssetFixtures(): void {
  store = buildStore();
}

/** Summaries derive `usedByCount` from the usage table, so it never drifts. */
export function toAssetSummary(asset: AssetDetail, usage: AssetUsage[]): AssetSummary {
  return { ...asset, usedByCount: usage.length };
}

export function decorateAsset(asset: AssetDetail, usage: AssetUsage[]): AssetDetail {
  return {
    ...asset,
    usedByCount: usage.length,
    pins: usage.filter((entry) => entry.pinned).map((entry) => ({ consumer: entry.id, version: entry.version })),
  };
}

export function nextAssetSequence(): number {
  store.sequence += 1;
  return store.sequence;
}
