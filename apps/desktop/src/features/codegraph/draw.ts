/** Canvas 2D painting of the visible part of a scene. */
import type { GraphBoundary, GraphSymbol } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import type { Box } from "./layout";
import {
  boxOf,
  CARD_TEXT_ZOOM,
  intersects,
  visibleEdges,
  type Camera,
  type Scene,
  type SpatialIndex,
} from "./scene";

export const THEME_TOKENS = {
  bg: "--bg",
  panel: "--panel",
  frame: "--panel-alt",
  border: "--border",
  text: "--text",
  muted: "--text-muted",
  accent: "--accent",
  spark: "--spark",
  success: "--success",
  warn: "--warn-border",
  danger: "--danger",
} as const;

export type Theme = Record<keyof typeof THEME_TOKENS, string>;

export const BOUNDARY_COLOR: Record<GraphBoundary, keyof Theme> = {
  ui: "accent",
  ipc: "spark",
  backend: "success",
  shared: "muted",
  tooling: "warn",
  test: "danger",
};

export const POPUP_ROW = 20;
export const POPUP_ROWS = 12;
const POPUP_W = 260;

export interface Popup extends Box {
  rows: GraphSymbol[];
  more: number;
}

/** Function list of the selected file, in screen space below its card. */
export function popupOf(scene: Scene, camera: Camera, symbols: GraphSymbol[] | undefined): Popup | undefined {
  const file = scene.layout.files[scene.selectedFile];
  if (!file || !symbols?.length || camera.k < CARD_TEXT_ZOOM || (scene.closedBy[file.frame] as number) >= 0) {
    return undefined;
  }
  const rows = symbols.slice(0, POPUP_ROWS);
  const more = symbols.length - rows.length;
  return {
    x: (file.x - camera.x) * camera.k,
    y: (file.y + file.h - camera.y) * camera.k + 4,
    w: POPUP_W,
    h: (rows.length + (more ? 1 : 0)) * POPUP_ROW + 8,
    rows,
    more,
  };
}

export interface View {
  width: number;
  height: number;
  camera: Camera;
  theme: Theme;
  symbols?: GraphSymbol[];
  selectedSymbol?: string;
  /** Frame under the pointer or picked by keyboard. */
  focusFrame?: number;
}

function clip(text: string, chars: number): string {
  return text.length > chars ? `${text.slice(0, Math.max(1, chars - 1))}…` : text;
}

/** Where the segment from a box centre towards a point leaves the box. */
function borderPoint(box: Box, towardX: number, towardY: number): [number, number] {
  const x = box.x + box.w / 2;
  const y = box.y + box.h / 2;
  const dx = towardX - x;
  const dy = towardY - y;
  const t = Math.min(box.w / 2 / Math.abs(dx || 1e-6), box.h / 2 / Math.abs(dy || 1e-6), 1);
  return [x + dx * t, y + dy * t];
}

function drawArrow(ctx: CanvasRenderingContext2D, from: Box, to: Box, label: string, k: number): void {
  const ax = from.x + from.w / 2;
  const ay = from.y + from.h / 2;
  const bx = to.x + to.w / 2;
  const by = to.y + to.h / 2;
  const length = Math.hypot(bx - ax, by - ay) || 1;
  // Bend to the left of travel so the two directions of a pair stay apart.
  const bend = Math.min(length * 0.15, 60 / k);
  const cx = (ax + bx) / 2 + ((by - ay) / length) * bend;
  const cy = (ay + by) / 2 - ((bx - ax) / length) * bend;
  const [sx, sy] = borderPoint(from, cx, cy);
  const [ex, ey] = borderPoint(to, cx, cy);
  ctx.beginPath();
  ctx.moveTo(sx, sy);
  ctx.quadraticCurveTo(cx, cy, ex, ey);
  ctx.stroke();
  const angle = Math.atan2(ey - cy, ex - cx);
  const head = 8 / k;
  ctx.setLineDash([]);
  ctx.beginPath();
  ctx.moveTo(ex, ey);
  ctx.lineTo(ex - head * Math.cos(angle - 0.4), ey - head * Math.sin(angle - 0.4));
  ctx.lineTo(ex - head * Math.cos(angle + 0.4), ey - head * Math.sin(angle + 0.4));
  ctx.closePath();
  ctx.fill();
  if (label) ctx.fillText(label, (sx + 2 * cx + ex) / 4, (sy + 2 * cy + ey) / 4);
}

/**
 * Proportional boundary stripe plus "name · files · boundaries". `top` is pushed
 * down so a parent's title never covers its child's; returns the title's bottom.
 */
function drawFrameHeader(
  ctx: CanvasRenderingContext2D,
  scene: Scene,
  index: number,
  top: number,
  k: number,
  theme: Theme,
): number {
  const frame = scene.layout.frames[index]!;
  const screen = frame.w * k;
  const stripe = 4 / k;
  const band = Math.max(28, 30 / k);
  if (screen < 40 || top + stripe + band > frame.y + frame.h) return top;
  const counts = Object.entries(scene.boundaryCounts[index] ?? {}) as [GraphBoundary, number][];
  counts.sort((a, b) => b[1] - a[1]);
  const total = counts.reduce((sum, [, count]) => sum + count, 0) || 1;
  ctx.fillStyle = theme.frame;
  ctx.fillRect(frame.x, top, frame.w, stripe + band);
  let x = frame.x;
  for (const [boundary, count] of counts) {
    ctx.fillStyle = theme[BOUNDARY_COLOR[boundary]];
    ctx.fillRect(x, top, (frame.w * count) / total, stripe);
    x += (frame.w * count) / total;
  }
  const chars = Math.floor(screen / 7);
  ctx.textAlign = "left";
  ctx.fillStyle = theme.text;
  ctx.font = `600 ${12 / k}px system-ui, sans-serif`;
  ctx.fillText(clip(frame.label, chars), frame.x + 6 / k, top + stripe + band * 0.3);
  ctx.fillStyle = theme.muted;
  ctx.font = `${10.5 / k}px system-ui, sans-serif`;
  const names = counts.map(([boundary]) => vi.codegraph.boundaries[boundary]).join(", ");
  ctx.fillText(clip(vi.codegraph.frameFacts(total, names), chars + 3), frame.x + 6 / k, top + stripe + band * 0.75);
  return top + stripe + band;
}

export function drawScene(ctx: CanvasRenderingContext2D, scene: Scene, spatial: SpatialIndex, view: View): void {
  const { camera, theme, width, height } = view;
  const { layout, closedBy } = scene;
  const k = camera.k;
  const margin = 100 / k;
  const area = { x: camera.x - margin, y: camera.y - margin, w: width / k + 2 * margin, h: height / k + 2 * margin };
  ctx.fillStyle = theme.bg;
  ctx.fillRect(0, 0, width, height);
  ctx.save();
  ctx.scale(k, k);
  ctx.translate(-camera.x, -camera.y);
  ctx.textBaseline = "middle";
  ctx.textAlign = "left";

  const frames = layout.frames.flatMap((frame, index) => {
    const closed = closedBy[index]!;
    const hidden = frame.parent < 0 || (closed >= 0 && closed !== index) || !intersects(frame, area);
    return hidden ? [] : [index];
  });
  for (const index of frames) {
    const frame = layout.frames[index]!;
    ctx.fillStyle = closedBy[index] === index ? theme.panel : theme.frame;
    ctx.fillRect(frame.x, frame.y, frame.w, frame.h);
    // A closed folder stands in for the selected file and its neighbours.
    const holds = closedBy[index] === index && scene.edges.some((edge) => edge.highlight && (edge.from === `d${index}` || edge.to === `d${index}`));
    const selected = scene.selectedFile >= 0 && closedBy[layout.files[scene.selectedFile]!.frame] === index;
    ctx.strokeStyle = selected || index === view.focusFrame ? theme.accent : holds ? theme.spark : theme.border;
    ctx.lineWidth = (selected || index === view.focusFrame ? 3 : holds ? 2 : 1) / k;
    ctx.strokeRect(frame.x, frame.y, frame.w, frame.h);
  }

  // Edges go under cards and titles.
  ctx.textAlign = "center";
  ctx.font = `${11 / k}px system-ui, sans-serif`;
  const shownEdges = visibleEdges(scene, view.focusFrame);
  const heaviest = Math.max(1, ...shownEdges.map(({ edge }) => edge.count));
  for (const { edge, lit } of shownEdges) {
    const from = boxOf(layout, edge.from);
    const to = boxOf(layout, edge.to);
    const bounds = {
      x: Math.min(from.x, to.x),
      y: Math.min(from.y, to.y),
      w: Math.max(from.x + from.w, to.x + to.w) - Math.min(from.x, to.x),
      h: Math.max(from.y + from.h, to.y + to.h) - Math.min(from.y, to.y),
    };
    if (!intersects(bounds, area)) continue;
    const color = edge.highlight === "out" ? theme.accent : edge.highlight === "in" ? theme.spark : lit ? theme.text : theme.muted;
    ctx.globalAlpha = lit ? 0.9 : 0.6;
    ctx.strokeStyle = color;
    ctx.fillStyle = color;
    ctx.lineWidth = (1 + 3 * (edge.count / heaviest)) / k;
    ctx.setLineDash(edge.ambiguous ? [6 / k, 4 / k] : []);
    drawArrow(ctx, from, to, lit && edge.count > 1 ? String(edge.count) : "", k);
  }
  ctx.globalAlpha = 1;
  ctx.setLineDash([]);

  const related = new Set<string>();
  for (const edge of scene.edges) {
    if (edge.highlight) related.add(edge.highlight === "out" ? edge.to : edge.from);
  }
  ctx.textAlign = "left";
  for (const index of spatial.query(area)) {
    const file = layout.files[index];
    if (!file || closedBy[file.frame]! >= 0) continue;
    const selected = index === scene.selectedFile;
    const linked = related.has(`f${index}`);
    ctx.globalAlpha = scene.selectedFile >= 0 && !selected && !linked ? 0.25 : 1;
    ctx.fillStyle = theme.panel;
    ctx.fillRect(file.x, file.y, file.w, file.h);
    ctx.fillStyle = theme[BOUNDARY_COLOR[file.boundary]];
    ctx.fillRect(file.x, file.y, 5, file.h);
    ctx.strokeStyle = selected ? theme.accent : linked ? theme.spark : theme.border;
    ctx.lineWidth = (selected ? 3 : linked ? 2 : 1) / k;
    ctx.strokeRect(file.x, file.y, file.w, file.h);
    if (k >= CARD_TEXT_ZOOM) {
      ctx.fillStyle = theme.text;
      ctx.font = "13px system-ui, sans-serif";
      ctx.fillText(clip(file.label, 24), file.x + 12, file.y + 14);
      ctx.fillStyle = theme.muted;
      ctx.font = "11px system-ui, sans-serif";
      ctx.fillText(vi.codegraph.boundaries[file.boundary], file.x + 12, file.y + 29);
    }
  }
  ctx.globalAlpha = 1;

  // Parents precede children, so each title knows where the one above ends.
  const titleBottom = new Map<number, number>();
  for (const index of frames) {
    const frame = layout.frames[index]!;
    const top = Math.max(frame.y, titleBottom.get(frame.parent) ?? frame.y);
    titleBottom.set(index, drawFrameHeader(ctx, scene, index, top, k, theme));
  }
  ctx.restore();

  const popup = popupOf(scene, camera, view.symbols);
  if (!popup) return;
  ctx.fillStyle = theme.panel;
  ctx.fillRect(popup.x, popup.y, popup.w, popup.h);
  ctx.strokeStyle = theme.accent;
  ctx.lineWidth = 1;
  ctx.strokeRect(popup.x, popup.y, popup.w, popup.h);
  ctx.textAlign = "left";
  ctx.textBaseline = "middle";
  ctx.font = "12px system-ui, sans-serif";
  popup.rows.forEach((symbol, row) => {
    ctx.fillStyle = symbol.id === view.selectedSymbol ? theme.accent : theme.text;
    ctx.fillText(
      clip(`${symbol.owner ? `${symbol.owner}.` : ""}${symbol.name}`, 30) + `  L${symbol.start_line}`,
      popup.x + 8,
      popup.y + 4 + row * POPUP_ROW + POPUP_ROW / 2,
    );
  });
  if (popup.more) {
    ctx.fillStyle = theme.muted;
    ctx.fillText(vi.codegraph.moreSymbols(popup.more), popup.x + 8, popup.y + popup.h - 4 - POPUP_ROW / 2);
  }
}
