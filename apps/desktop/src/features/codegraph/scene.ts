/** Level of detail, edge folding and hit testing over a layout. Pure. */
import type { CodegraphMapResult, GraphBoundary, GraphEdgeKind } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import type { GraphFilters } from "../../state/codegraphStore";
import type { Box, GraphLayout } from "./layout";

export interface Camera {
  /** World coordinate at the top-left corner of the viewport. */
  x: number;
  y: number;
  k: number;
}

/** A frame narrower than this on screen is drawn closed. */
export const COLLAPSE_PX = 90;
/** A group of small folders opens only once each of them can show its name. */
export const NAMED_PX = 56;
/** While a part is narrower than this on screen, the overview links whole parts. */
export const PART_PX = 520;
/** A folder holding more than this share of all files is shown as its subfolders. */
const PART_SHARE = 0.4;
/** Up to this many connections the selected file draws each one. */
export const SELECTED_EDGES = 24;
/** Past that, only the heaviest, and the rest grouped by folder. */
export const HUB_EDGES = 10;
export const GROUPED_EDGES = 8;
/** Names listed inside a closed frame. */
const LISTED = 12;
export const CARD_TEXT_ZOOM = 0.45;
/** Heaviest folder-pair edges drawn while nothing is focused or selected. */
export const OVERVIEW_EDGES = 24;
/** A focused folder can touch hundreds of pairs; only the heaviest stay readable. */
export const FOCUS_EDGES = 40;
/** Low enough to fit a map of several thousand files. */
export const MIN_ZOOM = 0.01;
export const MAX_ZOOM = 2.5;

export type NodeKey = `f${number}` | `d${number}`;

export interface SceneEdge {
  from: NodeKey;
  to: NodeKey;
  count: number;
  /** No resolved call behind it: drawn dashed. */
  ambiguous: boolean;
  /** Direction relative to the selected file. */
  highlight?: "in" | "out";
}

export interface Scene {
  layout: GraphLayout;
  /** Per frame: index of the closed frame that hides it, or -1. */
  closedBy: Int32Array;
  /** Folder-pair edges, heaviest first, then the selected file's own edges. */
  edges: SceneEdge[];
  /** Certain edges between the main parts of the repository, heaviest first. */
  overview: SceneEdge[];
  /** Per frame: names of what a closed frame holds. */
  contents: string[][];
  /** The selected file's connections: drawn one by one, and all of them. */
  selectedShown: number;
  selectedTotal: number;
  /** Folder-pair edges left out of the overview. */
  hiddenEdges: number;
  /** Per frame: files of each boundary below it. */
  boundaryCounts: Partial<Record<GraphBoundary, number>>[];
  selectedFile: number;
}

/** The frames around `keep` stay open at any zoom. */
export function closedFrames(layout: GraphLayout, zoom: number, keep = -1): Int32Array {
  const open = new Set<number>();
  for (let at = keep; at >= 0; at = layout.frames[at]!.parent) open.add(at);
  const closedBy = new Int32Array(layout.frames.length).fill(-1);
  const narrowest = new Map<number, number>();
  for (const frame of layout.frames) {
    if (layout.frames[frame.parent]?.others === undefined) continue;
    narrowest.set(frame.parent, Math.min(frame.w, narrowest.get(frame.parent) ?? frame.w));
  }
  const tooSmall = (index: number, width: number): boolean =>
    width * zoom < COLLAPSE_PX || (narrowest.get(index) ?? Infinity) * zoom < NAMED_PX;
  layout.frames.forEach((frame, index) => {
    if (frame.parent < 0) return;
    const above = closedBy[frame.parent] as number;
    closedBy[index] = above >= 0 ? above : !open.has(index) && tooSmall(index, frame.w) ? index : -1;
  });
  return closedBy;
}

/** Per frame: the main part of the repository it belongs to, or -1 above them. */
export function partsOf(layout: GraphLayout): Int32Array {
  const size = Array.from({ length: layout.frames.length }, () => 0);
  for (const file of layout.files) {
    for (let at = file.frame; at >= 0; at = layout.frames[at]!.parent) size[at]! += 1;
  }
  const below = layout.frames.map((): number[] => []);
  layout.frames.forEach((frame, index) => below[frame.parent]?.push(index));
  const parts = [...(below[0] ?? [])];
  for (let at = 0; at < parts.length; at += 1) {
    const index = parts[at]!;
    if (size[index]! > PART_SHARE * layout.files.length && below[index]!.length > 0) {
      parts.splice(at, 1, ...below[index]!);
      at -= 1;
    }
  }
  const chosen = new Set(parts);
  const of = new Int32Array(layout.frames.length).fill(-1);
  layout.frames.forEach((frame, index) => {
    // A split folder keeps its own files under its own name.
    of[index] = chosen.has(index) ? index : (of[frame.parent] ?? -1);
  });
  return of;
}

/** Changes exactly when the set of drawn frames or the grouping of edges does. */
export function foldKey(layout: GraphLayout, zoom: number, selectedPath?: string): string {
  const keep = layout.files.find((file) => file.path === selectedPath)?.frame ?? -1;
  const coarse = [...new Set(partsOf(layout))].filter((part) => part >= 0 && layout.frames[part]!.w * zoom < PART_PX);
  return `${closedFrames(layout, zoom, keep).join()};${coarse.join()}`;
}

export function boxOf(layout: GraphLayout, key: NodeKey): Box {
  const index = Number(key.slice(1));
  return (key[0] === "f" ? layout.files[index] : layout.frames[index]) as Box;
}

/**
 * Map links index into the map's file list while the layout keeps its own order,
 * so both are joined by path.
 */
export function buildScene(
  layout: GraphLayout,
  map: CodegraphMapResult,
  filters: GraphFilters,
  zoom: number,
  selectedPath?: string,
): Scene {
  const indexOfPath = new Map(layout.files.map((file, index) => [file.path, index]));
  const local = map.files.map((file) => indexOfPath.get(file.path) ?? -1);
  const kinds = new Set<GraphEdgeKind>(filters.kinds);
  const boundaries = new Set(filters.boundaries);
  const selectedFile = selectedPath === undefined ? -1 : (indexOfPath.get(selectedPath) ?? -1);
  const selectedFrame = layout.files[selectedFile]?.frame ?? -1;
  const closedBy = closedFrames(layout, zoom, selectedFrame);
  const partOf = partsOf(layout);
  const base = new Map<string, SceneEdge>();
  const overview = new Map<string, SceneEdge>();
  const guessed = new Map<string, SceneEdge>();
  const picked = new Map<string, SceneEdge>();
  /** Per picked edge: the file at its other end. */
  const otherEnd = new Map<string, number>();

  const partNode = (file: number): NodeKey => {
    const part = partOf[(layout.files[file] as { frame: number }).frame] as number;
    if (part < 0 || layout.frames[part]!.w * zoom >= PART_PX) return groupOf(file);
    const closed = closedBy[part] as number;
    return `d${closed >= 0 ? closed : part}`;
  };

  const groupOf = (file: number): NodeKey => {
    const frame = (layout.files[file] as { frame: number }).frame;
    const closed = closedBy[frame] as number;
    return `d${closed >= 0 ? closed : frame}`;
  };
  const shown = (file: number): NodeKey => {
    const closed = closedBy[(layout.files[file] as { frame: number }).frame] as number;
    return closed >= 0 ? `d${closed}` : `f${file}`;
  };
  const add = (into: Map<string, SceneEdge>, edge: SceneEdge, resolved: number): void => {
    if (edge.from === edge.to) return;
    const key = `${edge.from}>${edge.to}`;
    const found = into.get(key);
    if (found) {
      found.count += edge.count;
      if (resolved > 0) found.ambiguous = false;
    } else into.set(key, edge);
  };

  for (const link of map.links) {
    if (!kinds.has(link.kind)) continue;
    const from = local[link.from] ?? -1;
    const to = local[link.to] ?? -1;
    if (from < 0 || to < 0) continue;
    if (!boundaries.has(layout.files[from]!.boundary)) continue;
    if (!boundaries.has(layout.files[to]!.boundary)) continue;
    const count = link.resolved + (filters.resolvedOnly ? 0 : link.ambiguous);
    if (count === 0) continue;
    const ambiguous = link.resolved === 0;
    if (from === selectedFile || to === selectedFile) {
      const edge: SceneEdge = { from: shown(from), to: shown(to), count, ambiguous, highlight: from === selectedFile ? "out" : "in" };
      otherEnd.set(`${edge.from}>${edge.to}`, from === selectedFile ? to : from);
      add(picked, edge, link.resolved);
    } else {
      add(base, { from: groupOf(from), to: groupOf(to), count, ambiguous }, link.resolved);
      const between = { from: partNode(from), to: partNode(to), ambiguous };
      if (link.resolved > 0) add(overview, { ...between, count: link.resolved }, link.resolved);
      else add(guessed, { ...between, count }, 0);
    }
  }
  const heaviest = (edges: Iterable<SceneEdge>): SceneEdge[] => [...edges].sort((a, b) => b.count - a.count);
  const folded = heaviest(base.values());
  // A guess by name is mostly wrong between two parts, so it only shows when nothing is certain.
  const parts = heaviest((overview.size > 0 ? overview : guessed).values());

  // The outermost folder of `file` that does not also hold the selection.
  const around = new Set<number>();
  for (let at = selectedFrame; at >= 0; at = layout.frames[at]!.parent) around.add(at);
  const folderOf = (file: number): NodeKey | undefined => {
    let found: number | undefined;
    for (let at = layout.files[file]!.frame; at >= 0 && !around.has(at); at = layout.frames[at]!.parent) found = at;
    return found === undefined ? undefined : `d${found}`;
  };
  const own = heaviest(picked.values());
  const rest = new Map<string, SceneEdge>();
  for (const edge of own.slice(own.length > SELECTED_EDGES ? HUB_EDGES : SELECTED_EDGES)) {
    const folder = folderOf(otherEnd.get(`${edge.from}>${edge.to}`)!);
    if (!folder) continue;
    const moved = edge.highlight === "out" ? { ...edge, to: folder } : { ...edge, from: folder };
    add(rest, moved, edge.ambiguous ? 0 : 1);
  }
  const drawn = own.slice(0, own.length > SELECTED_EDGES ? HUB_EDGES : SELECTED_EDGES);
  return {
    layout,
    closedBy,
    edges: [...folded, ...drawn, ...heaviest(rest.values()).slice(0, GROUPED_EDGES)],
    overview: parts,
    contents: contentsOf(layout),
    selectedShown: drawn.length,
    selectedTotal: own.length,
    hiddenEdges: Math.max(0, parts.length - OVERVIEW_EDGES),
    boundaryCounts: countBoundaries(layout),
    selectedFile,
  };
}

function contentsOf(layout: GraphLayout): string[][] {
  const contents = layout.frames.map((): string[] => []);
  layout.frames.forEach((frame) =>
    contents[frame.parent]?.push(frame.others === undefined ? `${frame.label}/` : vi.codegraph.otherFolders(frame.others)),
  );
  for (const file of layout.files) {
    const into = contents[file.frame]!;
    if (into.length < LISTED) into.push(file.label);
  }
  return contents;
}

function countBoundaries(layout: GraphLayout): Scene["boundaryCounts"] {
  const counts: Scene["boundaryCounts"] = layout.frames.map(() => ({}));
  for (const file of layout.files) {
    for (let at = file.frame; at >= 0; at = layout.frames[at]!.parent) {
      const into = counts[at]!;
      into[file.boundary] = (into[file.boundary] ?? 0) + 1;
    }
  }
  return counts;
}

/** True when the node is the frame or lies anywhere inside it. */
export function within(layout: GraphLayout, key: NodeKey, frame: number): boolean {
  const index = Number(key.slice(1));
  for (let at = key[0] === "f" ? layout.files[index]!.frame : index; at >= 0; at = layout.frames[at]!.parent) {
    if (at === frame) return true;
  }
  return false;
}

/** What is painted: the selection's edges, else the focused frame's, else the heaviest few. */
export function visibleEdges(scene: Scene, focus: number | undefined): { edge: SceneEdge; lit: boolean }[] {
  if (focus !== undefined && focus >= 0) {
    // A folder's own edges are those crossing its border.
    return scene.edges
      .filter((edge) => within(scene.layout, edge.from, focus) !== within(scene.layout, edge.to, focus))
      .sort((a, b) => b.count - a.count)
      .slice(0, FOCUS_EDGES)
      .map((edge) => ({ edge, lit: true }));
  }
  if (scene.selectedFile >= 0) {
    return scene.edges.filter((edge) => edge.highlight).map((edge) => ({ edge, lit: true }));
  }
  return scene.overview.slice(0, OVERVIEW_EDGES).map((edge) => ({ edge, lit: false }));
}

/** Deepest visible frame under a world point, the root excluded. */
export function frameAt(scene: Scene, x: number, y: number): number | undefined {
  for (let index = scene.layout.frames.length - 1; index >= 0; index -= 1) {
    const frame = scene.layout.frames[index]!;
    const closed = scene.closedBy[index]!;
    if (frame.parent >= 0 && (closed < 0 || closed === index) && intersects(frame, { x, y, w: 0, h: 0 })) return index;
  }
  return undefined;
}

/** Box around the selected file and everything it connects to. */
export function neighborhood(scene: Scene): Box | undefined {
  const selected = scene.layout.files[scene.selectedFile];
  if (!selected) return undefined;
  const boxes = [
    selected as Box,
    ...scene.edges.filter((edge) => edge.highlight).flatMap((edge) => [boxOf(scene.layout, edge.from), boxOf(scene.layout, edge.to)]),
  ];
  const x = Math.min(...boxes.map((box) => box.x));
  const y = Math.min(...boxes.map((box) => box.y));
  return {
    x,
    y,
    w: Math.max(...boxes.map((box) => box.x + box.w)) - x,
    h: Math.max(...boxes.map((box) => box.y + box.h)) - y,
  };
}

const CELL = 400;

export interface SpatialIndex {
  query(area: Box): number[];
}

export function indexBoxes(boxes: readonly Box[]): SpatialIndex {
  const cells = new Map<string, number[]>();
  const visit = (area: Box, run: (key: string) => void): void => {
    for (let x = Math.floor(area.x / CELL); x <= Math.floor((area.x + area.w) / CELL); x += 1) {
      for (let y = Math.floor(area.y / CELL); y <= Math.floor((area.y + area.h) / CELL); y += 1) run(`${x},${y}`);
    }
  };
  boxes.forEach((box, index) =>
    visit(box, (key) => {
      const cell = cells.get(key);
      if (cell) cell.push(index);
      else cells.set(key, [index]);
    }),
  );
  return {
    query(area) {
      const found = new Set<number>();
      const columns = area.w / CELL;
      const rows = area.h / CELL;
      // A very wide view touches more cells than there are boxes.
      if (columns * rows > boxes.length) boxes.forEach((_, index) => found.add(index));
      else visit(area, (key) => cells.get(key)?.forEach((index) => found.add(index)));
      return [...found].filter((index) => intersects(boxes[index] as Box, area));
    },
  };
}

export function intersects(a: Box, b: Box): boolean {
  return a.x <= b.x + b.w && b.x <= a.x + a.w && a.y <= b.y + b.h && b.y <= a.y + a.h;
}

export interface Hit {
  type: "file" | "frame";
  index: number;
}

export function hitTest(scene: Scene, spatial: SpatialIndex, x: number, y: number): Hit | undefined {
  const point = { x, y, w: 0, h: 0 };
  for (const index of spatial.query(point)) {
    const file = scene.layout.files[index];
    if (file && (scene.closedBy[file.frame] as number) < 0) return { type: "file", index };
  }
  for (let index = scene.layout.frames.length - 1; index >= 0; index -= 1) {
    const frame = scene.layout.frames[index] as Box & { parent: number };
    const closed = scene.closedBy[index] as number;
    if (frame.parent >= 0 && (closed < 0 || closed === index) && intersects(frame, point)) {
      return { type: "frame", index };
    }
  }
  return undefined;
}

/** Full path of whatever is under the pointer, for names too small to draw. */
export function hoverName(scene: Scene, hit: Hit | undefined): string {
  if (!hit) return "";
  if (hit.type === "file") return scene.layout.files[hit.index]?.path ?? "";
  const frame = scene.layout.frames[hit.index];
  if (!frame) return "";
  return frame.path.replace(/\*$/, vi.codegraph.otherFolders(frame.others ?? 0));
}

export function fitCamera(box: Box, width: number, height: number): Camera {
  const k = Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, Math.min(width / (box.w + 40), height / (box.h + 40))));
  return { k, x: box.x + box.w / 2 - width / 2 / k, y: box.y + box.h / 2 - height / 2 / k };
}

/**
 * The camera after the canvas changed size or the map grew. A view of the whole
 * map is fitted again; otherwise the zoom stays and a selection that was visible stays visible,
 * at the same relative place.
 */
export function reframe(
  camera: Camera,
  from: { width: number; height: number },
  to: { width: number; height: number },
  wasRoot: Box,
  root: Box,
  selected: Box | undefined,
): Camera {
  const fitted = fitCamera(wasRoot, from.width, from.height);
  const near = (a: number, b: number) => Math.abs(a - b) * camera.k < 1;
  if (Math.abs(camera.k / fitted.k - 1) < 0.001 && near(camera.x, fitted.x) && near(camera.y, fitted.y)) {
    return fitCamera(root, to.width, to.height);
  }
  if (!selected) return camera;
  const axis = (at: number, size: number, start: number, before: number, after: number) => {
    const offset = (at - start) * camera.k;
    const length = size * camera.k;
    if (offset + length <= 0 || offset >= before) return start;
    if (offset >= 0 && offset + length <= after) return start;
    const centre = ((offset + length / 2) / before) * after;
    const placed = Math.max(0, Math.min(after - length, centre - length / 2));
    return at - placed / camera.k;
  };
  return {
    k: camera.k,
    x: axis(selected.x, selected.w, camera.x, from.width, to.width),
    y: axis(selected.y, selected.h, camera.y, from.height, to.height),
  };
}

export function zoomAt(camera: Camera, factor: number, px: number, py: number): Camera {
  const k = Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, camera.k * factor));
  return { k, x: camera.x + px / camera.k - px / k, y: camera.y + py / camera.k - py / k };
}

/** Nearest open file card in an arrow-key direction. */
export function neighborFile(scene: Scene, from: number, dx: number, dy: number): number {
  const origin = scene.layout.files[from];
  let best = from;
  let bestScore = Infinity;
  scene.layout.files.forEach((file, index) => {
    if (index === from) return;
    const x = file.x - (origin?.x ?? 0);
    const y = file.y - (origin?.y ?? 0);
    const along = x * dx + y * dy;
    if (along <= 0) return;
    const score = along + 3 * Math.abs(x * dy - y * dx);
    if (score < bestScore) {
      bestScore = score;
      best = index;
    }
  });
  return best;
}
