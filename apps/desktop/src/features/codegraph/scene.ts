/** Level of detail, edge folding and hit testing over a layout. Pure. */
import type { CodegraphMapResult, GraphBoundary, GraphEdgeKind } from "../../generated/protocol";
import type { GraphFilters } from "../../state/codegraphStore";
import type { Box, GraphLayout } from "./layout";

export interface Camera {
  /** World coordinate at the top-left corner of the viewport. */
  x: number;
  y: number;
  k: number;
}

/** A frame narrower than this on screen is drawn closed. */
export const COLLAPSE_PX = 260;
export const CARD_TEXT_ZOOM = 0.45;
/** Heaviest folder-pair edges drawn while nothing is focused or selected. */
export const OVERVIEW_EDGES = 24;
/** A focused folder can touch hundreds of pairs; only the heaviest stay readable. */
export const FOCUS_EDGES = 40;
export const MIN_ZOOM = 0.04;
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
  /** Folder-pair edges left out of the overview. */
  hiddenEdges: number;
  /** Per frame: files of each boundary below it. */
  boundaryCounts: Partial<Record<GraphBoundary, number>>[];
  selectedFile: number;
}

export function closedFrames(layout: GraphLayout, zoom: number): Int32Array {
  const closedBy = new Int32Array(layout.frames.length).fill(-1);
  layout.frames.forEach((frame, index) => {
    if (frame.parent < 0) return;
    const above = closedBy[frame.parent] as number;
    closedBy[index] = above >= 0 ? above : frame.w * zoom < COLLAPSE_PX ? index : -1;
  });
  return closedBy;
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
  const closedBy = closedFrames(layout, zoom);
  const indexOfPath = new Map(layout.files.map((file, index) => [file.path, index]));
  const local = map.files.map((file) => indexOfPath.get(file.path) ?? -1);
  const kinds = new Set<GraphEdgeKind>(filters.kinds);
  const boundaries = new Set(filters.boundaries);
  const selectedFile = selectedPath === undefined ? -1 : (indexOfPath.get(selectedPath) ?? -1);
  const base = new Map<string, SceneEdge>();
  const picked = new Map<string, SceneEdge>();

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
      add(
        picked,
        { from: shown(from), to: shown(to), count, ambiguous, highlight: from === selectedFile ? "out" : "in" },
        link.resolved,
      );
    } else {
      add(base, { from: groupOf(from), to: groupOf(to), count, ambiguous }, link.resolved);
    }
  }
  const folded = [...base.values()].sort((a, b) => b.count - a.count);
  return {
    layout,
    closedBy,
    edges: [...folded, ...picked.values()],
    hiddenEdges: Math.max(0, folded.length - OVERVIEW_EDGES),
    boundaryCounts: countBoundaries(layout),
    selectedFile,
  };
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
  return scene.edges.slice(0, OVERVIEW_EDGES).map((edge) => ({ edge, lit: false }));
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

export function fitCamera(box: Box, width: number, height: number): Camera {
  const k = Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, Math.min(width / (box.w + 40), height / (box.h + 40))));
  return { k, x: box.x + box.w / 2 - width / 2 / k, y: box.y + box.h / 2 - height / 2 / k };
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
