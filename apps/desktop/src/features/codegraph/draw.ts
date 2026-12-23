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
  title: string;
}

/** Side of the square that closes the popup, in its top right corner. */
export const POPUP_CLOSE = POPUP_ROW;

const shared = (a: Box, b: Box): number =>
  Math.max(0, Math.min(a.x + a.w, b.x + b.w) - Math.max(a.x, b.x)) *
  Math.max(0, Math.min(a.y + a.h, b.y + b.h) - Math.max(a.y, b.y));

/** Function list of the selected file, in screen space on the side of its card that hides least. */
export function popupOf(
  scene: Scene,
  camera: Camera,
  symbols: GraphSymbol[] | undefined,
  view: { width: number; height: number },
): Popup | undefined {
  const file = scene.layout.files[scene.selectedFile];
  if (!file || !symbols?.length || camera.k < CARD_TEXT_ZOOM || (scene.closedBy[file.frame] as number) >= 0) {
    return undefined;
  }
  const onScreen = (box: Box): Box => ({
    x: (box.x - camera.x) * camera.k,
    y: (box.y - camera.y) * camera.k,
    w: box.w * camera.k,
    h: box.h * camera.k,
  });
  // A title row, the symbols that fit and the "more" row.
  const fitting = Math.max(1, Math.floor((view.height / 2 - 8) / POPUP_ROW) - 2);
  const rows = symbols.slice(0, Math.min(POPUP_ROWS, fitting));
  const more = symbols.length - rows.length;
  const h = (rows.length + 1 + (more ? 1 : 0)) * POPUP_ROW + 8;
  const card = onScreen(file);
  const clamp = (value: number, high: number): number => Math.max(0, Math.min(value, high));
  const left = clamp(card.x, view.width - POPUP_W);
  const top = clamp(card.y, view.height - h);
  const sides = [
    { x: left, y: card.y + card.h + 4 },
    { x: left, y: card.y - h - 4 },
    { x: card.x + card.w + 4, y: top },
    { x: card.x - POPUP_W - 4, y: top },
    // Nothing fits beside the card: a corner of the canvas.
    { x: view.width - POPUP_W, y: 0 },
    { x: 0, y: 0 },
    { x: view.width - POPUP_W, y: view.height - h },
    { x: 0, y: view.height - h },
  ];
  const linked = scene.edges
    .filter((edge) => edge.highlight)
    .map((edge) => boxOf(scene.layout, edge.highlight === "out" ? edge.to : edge.from))
    .map(onScreen);
  const hidden = (spot: { x: number; y: number }): number => {
    const box = { ...spot, w: POPUP_W, h };
    const outside = POPUP_W * h - shared(box, { x: 0, y: 0, w: view.width, h: view.height });
    // Only boxes small enough to be a neighbour: a large folder lies under any spot.
    const cards = linked.filter((other) => other.w * other.h < view.width * view.height * 0.1);
    return outside * 100 + shared(box, card) * 100 + cards.reduce((sum, other) => sum + shared(box, other), 0);
  };
  const spot = sides.reduce((best, next) => (hidden(next) < hidden(best) ? next : best));
  return { ...spot, w: POPUP_W, h, rows, more, title: file.label };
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

const SMALL_CARD_H = 10;
const SMALL_CARD_W = 34;

function clip(text: string, chars: number): string {
  return text.length > chars ? `${text.slice(0, Math.max(1, chars - 1))}…` : text;
}

type Point = [number, number];
export type Curve = [Point, Point, Point];

const holds = (box: Box, [x, y]: Point): boolean => x > box.x && x < box.x + box.w && y > box.y && y < box.y + box.h;

const covers = (outer: Box, inner: Box): boolean =>
  inner.x >= outer.x && inner.y >= outer.y && inner.x + inner.w <= outer.x + outer.w && inner.y + inner.h <= outer.y + outer.h;

const lerp = (a: Point, b: Point, t: number): Point => [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];

/** The piece of a quadratic curve between two parameters. */
function piece([p0, p1, p2]: Curve, t0: number, t1: number): Curve {
  const blend = (u: number, v: number): Point => lerp(lerp(p0, p1, u), lerp(p1, p2, u), v);
  return [blend(t0, t0), blend(t0, t1), blend(t1, t1)];
}

/** Where the curve crosses the border of `box`, between a parameter inside and one outside. */
function crossing(curve: Curve, box: Box, inside: number, outside: number): number {
  let near = inside;
  let far = outside;
  for (let step = 0; step < 24; step += 1) {
    const middle = (near + far) / 2;
    if (holds(box, piece(curve, middle, middle)[0])) near = middle;
    else far = middle;
  }
  return far;
}

/** From a folder's own wall to something inside it. */
function fromWall(outer: Box, inner: Box): Curve {
  const x = inner.x + inner.w / 2;
  const y = inner.y + inner.h / 2;
  const walls: [number, Point, Point][] = [
    [inner.x - outer.x, [outer.x, y], [inner.x, y]],
    [outer.x + outer.w - inner.x - inner.w, [outer.x + outer.w, y], [inner.x + inner.w, y]],
    [outer.y + outer.h - inner.y - inner.h, [x, outer.y + outer.h], [x, inner.y + inner.h]],
    [inner.y - outer.y, [x, outer.y], [x, inner.y]],
  ];
  const [, start, end] = walls.reduce((best, wall) => (wall[0] < best[0] ? wall : best));
  return [start, lerp(start, end, 0.5), end];
}

/** A bent arrow that starts and ends on the two borders; undefined when the boxes leave no gap. */
export function arrowCurve(from: Box, to: Box, maxBend: number): Curve | undefined {
  if (covers(from, to)) return fromWall(from, to);
  if (covers(to, from)) {
    const [start, middle, end] = fromWall(to, from);
    return [end, middle, start];
  }
  const a: Point = [from.x + from.w / 2, from.y + from.h / 2];
  const b: Point = [to.x + to.w / 2, to.y + to.h / 2];
  const length = Math.hypot(b[0] - a[0], b[1] - a[1]) || 1;
  // Bend to the left of travel so the two directions of a pair stay apart.
  const bend = Math.min(length * 0.15, maxBend);
  const curve: Curve = [
    a,
    [(a[0] + b[0]) / 2 + ((b[1] - a[1]) / length) * bend, (a[1] + b[1]) / 2 - ((b[0] - a[0]) / length) * bend],
    b,
  ];
  const leave = holds(from, b) ? 1 : crossing(curve, from, 0, 1);
  const enter = holds(to, a) ? 0 : crossing(curve, to, 1, 0);
  return leave < enter ? piece(curve, leave, enter) : undefined;
}

function drawArrow(ctx: CanvasRenderingContext2D, from: Box, to: Box, label: string, k: number): void {
  const curve = arrowCurve(from, to, 60 / k);
  if (!curve) return;
  const [[sx, sy], [cx, cy], [ex, ey]] = curve;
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

/** The longest of `names` that fits, at the largest font size; else the first one cut short. */
export function fitLabel(
  measure: (text: string, size: number) => number,
  names: readonly string[],
  max: number,
  sizes: readonly number[],
): { text: string; size: number } | undefined {
  for (const text of names) {
    for (const size of sizes) if (measure(text, size) <= max) return { text, size };
  }
  const size = sizes[sizes.length - 1]!;
  const first = names[0]!;
  for (let length = first.length - 1; length >= 2; length -= 1) {
    const text = `${first.slice(0, length)}…`;
    if (measure(text, size) <= max) return { text, size };
  }
  return undefined;
}

/** A folder title in screen pixels `px`, shrinking down to 9 before it is cut. */
function drawName(
  ctx: CanvasRenderingContext2D,
  frame: { label: string; others?: number },
  x: number,
  y: number,
  room: number,
  px: number,
  k: number,
): void {
  const font = (size: number) => `600 ${size / k}px system-ui, sans-serif`;
  const names = frame.others === undefined ? [frame.label] : [vi.codegraph.otherFolders(frame.others), `+${frame.others}`];
  const label = fitLabel(
    (text, size) => {
      ctx.font = font(size);
      return ctx.measureText(text).width;
    },
    names,
    room,
    [px, 10, 9],
  );
  if (!label) return;
  ctx.font = font(label.size);
  ctx.fillText(label.text, x, y);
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
  if (screen < 24) return top;
  if (top + stripe + band > frame.y + frame.h) {
    // Too flat for the two-line title: the name alone.
    if (top + 14 / k <= frame.y + frame.h) {
      ctx.textAlign = "left";
      ctx.fillStyle = theme.text;
      drawName(ctx, frame, frame.x + 4 / k, top + 7 / k, frame.w - 6 / k, 11, k);
      return top + 14 / k;
    }
    return top;
  }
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
  drawName(ctx, frame, frame.x + 6 / k, top + stripe + band * 0.3, frame.w - 8 / k, 12, k);
  ctx.fillStyle = theme.muted;
  ctx.font = `${10.5 / k}px system-ui, sans-serif`;
  const names = counts.map(([boundary]) => vi.codegraph.boundaries[boundary]).join(", ");
  ctx.fillText(clip(vi.codegraph.frameFacts(total, names), chars + 3), frame.x + 6 / k, top + stripe + band * 0.75);
  return top + stripe + band;
}

/** A closed folder says what is inside instead of staying blank. */
function drawContents(ctx: CanvasRenderingContext2D, scene: Scene, index: number, top: number, k: number, theme: Theme): void {
  const frame = scene.layout.frames[index]!;
  const screen = frame.w * k;
  const line = 14 / k;
  const rows = Math.floor((frame.y + frame.h - top) / line);
  const names = scene.contents[index] ?? [];
  if (screen < 60 || rows < 1) return;
  ctx.textAlign = "left";
  ctx.fillStyle = theme.muted;
  ctx.font = `${10.5 / k}px system-ui, sans-serif`;
  const shown = names.slice(0, names.length > rows ? rows - 1 : rows);
  if (names.length > rows) shown.push("…");
  shown.forEach((name, row) => ctx.fillText(clip(name, Math.floor(screen / 6.5)), frame.x + 8 / k, top + line * (row + 0.6)));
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
    } else if (file.h * k >= SMALL_CARD_H && file.w * k >= SMALL_CARD_W) {
      // Too small for two lines: the name alone, at a readable screen size.
      ctx.fillStyle = theme.text;
      ctx.font = `${9 / k}px system-ui, sans-serif`;
      const label = fitLabel((text) => ctx.measureText(text).width, [file.label], file.w - 8 / k, [9]);
      if (label) ctx.fillText(label.text, file.x + 6 / k, file.y + file.h / 2);
    }
  }
  ctx.globalAlpha = 1;

  // Parents precede children, so each title knows where the one above ends.
  const titleBottom = new Map<number, number>();
  for (const index of frames) {
    const frame = layout.frames[index]!;
    const top = Math.max(frame.y, titleBottom.get(frame.parent) ?? frame.y);
    const below = drawFrameHeader(ctx, scene, index, top, k, theme);
    titleBottom.set(index, below);
    if (closedBy[index] === index) drawContents(ctx, scene, index, below, k, theme);
  }
  ctx.restore();

  const popup = popupOf(scene, camera, view.symbols, view);
  if (!popup) return;
  ctx.fillStyle = theme.panel;
  ctx.fillRect(popup.x, popup.y, popup.w, popup.h);
  ctx.strokeStyle = theme.accent;
  ctx.lineWidth = 1;
  ctx.strokeRect(popup.x, popup.y, popup.w, popup.h);
  ctx.textAlign = "left";
  ctx.textBaseline = "middle";
  ctx.font = "12px system-ui, sans-serif";
  ctx.fillStyle = theme.muted;
  ctx.fillText(clip(popup.title, 30), popup.x + 8, popup.y + 4 + POPUP_ROW / 2);
  ctx.fillText(vi.codegraph.closePopup, popup.x + popup.w - POPUP_CLOSE + 4, popup.y + 4 + POPUP_ROW / 2);
  popup.rows.forEach((symbol, row) => {
    ctx.fillStyle = symbol.id === view.selectedSymbol ? theme.accent : theme.text;
    ctx.fillText(
      clip(`${symbol.owner ? `${symbol.owner}.` : ""}${symbol.name}`, 30) + `  L${symbol.start_line}`,
      popup.x + 8,
      popup.y + 4 + (row + 1) * POPUP_ROW + POPUP_ROW / 2,
    );
  });
  if (popup.more) {
    ctx.fillStyle = theme.muted;
    ctx.fillText(vi.codegraph.moreSymbols(popup.more), popup.x + 8, popup.y + popup.h - 4 - POPUP_ROW / 2);
  }
}
