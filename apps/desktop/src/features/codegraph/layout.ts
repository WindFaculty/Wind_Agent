/** Nested folder frames with file cards. Pure: runs in a Web Worker and in tests. */
import type { GraphBoundary } from "../../generated/protocol";

export interface LayoutInput {
  path: string;
  boundary: GraphBoundary;
}

export interface Box {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface FrameBox extends Box {
  /** Folder path; "" is the workspace root. */
  path: string;
  label: string;
  /** Index in `frames`; -1 for the root. Parents always precede children. */
  parent: number;
  depth: number;
  /** Set on a frame that stands for this many small sibling folders. */
  others?: number;
}

export interface FileBox extends Box {
  path: string;
  label: string;
  frame: number;
  boundary: GraphBoundary;
}

export interface GraphLayout {
  frames: FrameBox[];
  files: FileBox[];
}

export const CARD_W = 180;
export const CARD_H = 40;
export const GAP = 16;
export const PAD = 16;
export const HEADER = 28;

interface Folder {
  path: string;
  folders: Map<string, Folder>;
  files: LayoutInput[];
  others?: number;
}

/** A folder below this share of all files is too small to carry its own name in the overview. */
const SMALL_SHARE = 1 / 100;
const SMALL_FILES = 4;
/** A repository with fewer files than this shows every folder on its own. */
const GROUP_FROM = 40;

const dirOf = (path: string): string => path.slice(0, Math.max(0, path.lastIndexOf("/")));
const baseOf = (path: string): string => path.slice(path.lastIndexOf("/") + 1);

function folderTree(files: readonly LayoutInput[]): Folder {
  const root: Folder = { path: "", folders: new Map(), files: [] };
  for (const file of files) {
    let folder = root;
    const parts = file.path.split("/");
    for (const part of parts.slice(0, -1)) {
      let next = folder.folders.get(part);
      if (!next) {
        next = { path: folder.path ? `${folder.path}/${part}` : part, folders: new Map(), files: [] };
        folder.folders.set(part, next);
      }
      folder = next;
    }
    folder.files.push(file);
  }
  return root;
}

/** A folder whose only content is one folder shares its frame. */
function compact(folder: Folder): Folder {
  let current = folder;
  while (current.files.length === 0 && current.folders.size === 1) {
    current = current.folders.values().next().value as Folder;
  }
  return current;
}

const countFiles = (folder: Folder): number =>
  [...folder.folders.values()].reduce((sum, child) => sum + countFiles(child), folder.files.length);

/** Sibling folders too small to read become one frame, listed by name while closed. */
function subfolders(folder: Folder, small: number): Folder[] {
  const all = [...folder.folders.keys()].sort().map((name) => compact(folder.folders.get(name) as Folder));
  if (folder.others) return all;
  const tiny = all.filter((child) => countFiles(child) <= small);
  if (tiny.length < 2) return all;
  const path = folder.path ? `${folder.path}/*` : "*";
  const group: Folder = { path, files: [], others: tiny.length, folders: new Map(tiny.map((child) => [child.path, child])) };
  return [...all.filter((child) => !tiny.includes(child)), group];
}

interface Sized {
  w: number;
  h: number;
  folder?: Sized[];
  path: string;
  file?: LayoutInput;
  others?: number;
  at: { x: number; y: number };
}

function measure(folder: Folder, aspect: number, small: number): Sized {
  const children: Sized[] = [
    // Tallest folders first, so a shelf is not stretched by one late tall box.
    ...subfolders(folder, small)
      .map((child) => measure(child, aspect, small))
      .sort((a, b) => Number(a.others !== undefined) - Number(b.others !== undefined) || b.h - a.h),
    ...[...folder.files]
      .sort((a, b) => a.path.localeCompare(b.path))
      .map((file) => ({ w: CARD_W, h: CARD_H, path: file.path, file, at: { x: 0, y: 0 } })),
  ];
  const area = children.reduce((sum, child) => sum + (child.w + GAP) * (child.h + GAP), 0);
  const widest = children.reduce((max, child) => Math.max(max, child.w), CARD_W);
  // Of a few shelf widths keep the one that stays largest when fitted to the canvas.
  let best: Shelves | undefined;
  for (const stretch of [0.7, 0.85, 1, 1.2, 1.45]) {
    const next = shelve(children, Math.max(widest, Math.sqrt(area * aspect) * stretch));
    if (!best || Math.max(next.w / aspect, next.h) < Math.max(best.w / aspect, best.h)) best = next;
  }
  const chosen = best as Shelves;
  children.forEach((child, index) => (child.at = chosen.at[index] as { x: number; y: number }));
  return { path: folder.path, others: folder.others, folder: children, w: chosen.w, h: chosen.h, at: { x: 0, y: 0 } };
}

interface Shelves {
  w: number;
  h: number;
  at: { x: number; y: number }[];
}

/** Rows of boxes no wider than `limit`, inside the frame's padding and header. */
function shelve(children: readonly Sized[], limit: number): Shelves {
  let x = 0;
  let y = 0;
  let row = 0;
  let width = CARD_W;
  const at = children.map((child) => {
    if (x > 0 && x + child.w > limit) {
      x = 0;
      y += row + GAP;
      row = 0;
    }
    const spot = { x: PAD + x, y: HEADER + PAD + y };
    x += child.w;
    width = Math.max(width, x);
    x += GAP;
    row = Math.max(row, child.h);
    return spot;
  });
  return { w: width + PAD * 2, h: HEADER + PAD * 2 + y + row, at };
}

function frameLabel(path: string, above: string): string {
  // Folders inside a group of small ones are named from the folder that holds the group.
  const parentPath = above.replace(/\/?\*$/, "");
  return parentPath ? path.slice(parentPath.length + 1) : path;
}

function emit(out: GraphLayout, node: Sized, parent: number, x: number, y: number): void {
  if (node.file) {
    out.files.push({
      path: node.path,
      label: baseOf(node.path),
      frame: parent,
      boundary: node.file.boundary,
      x,
      y,
      w: CARD_W,
      h: CARD_H,
    });
    return;
  }
  const above = out.frames[parent];
  const index = out.frames.length;
  out.frames.push({
    ...(node.others === undefined ? {} : { others: node.others }),
    path: node.path,
    label: above ? frameLabel(node.path, above.path) : node.path,
    parent,
    depth: above ? above.depth + 1 : 0,
    x,
    y,
    w: node.w,
    h: node.h,
  });
  for (const child of node.folder ?? []) emit(out, child, index, x + child.at.x, y + child.at.y);
}

/** `aspect` is the canvas width over height at the first layout. */
export function layoutGraph(files: readonly LayoutInput[], aspect = 1.6): GraphLayout {
  const out: GraphLayout = { frames: [], files: [] };
  const small = files.length < GROUP_FROM ? 0 : Math.max(SMALL_FILES, Math.round(files.length * SMALL_SHARE));
  emit(out, measure(folderTree(files), aspect, small), -1, 0, 0);
  return out;
}

const overlaps = (a: Box, b: Box): boolean =>
  a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;

function childrenOf(layout: GraphLayout, frame: number): Box[] {
  return [
    ...layout.frames.filter((item) => item.parent === frame),
    ...layout.files.filter((item) => item.frame === frame),
  ];
}

function translate(layout: GraphLayout, box: Box, dx: number, dy: number): void {
  box.x += dx;
  box.y += dy;
  const index = layout.frames.indexOf(box as FrameBox);
  if (index < 0) return;
  for (const child of childrenOf(layout, index)) translate(layout, child, dx, dy);
}

/** Grows a frame and pushes only what lies past the old edge, so nothing is reshuffled. */
function grow(layout: GraphLayout, frame: number, dw: number, dh: number): void {
  const box = layout.frames[frame];
  if (!box || (dw <= 0 && dh <= 0)) return;
  const right = box.x + box.w;
  const bottom = box.y + box.h;
  box.w += Math.max(0, dw);
  box.h += Math.max(0, dh);
  const parent = box.parent;
  const above = layout.frames[parent];
  if (!above) return;
  const siblings = childrenOf(layout, parent).filter((item) => item !== box);
  if (dw > 0) for (const item of siblings) if (item.x >= right) translate(layout, item, dw, 0);
  if (dh > 0) for (const item of siblings) if (item.y >= bottom) translate(layout, item, 0, dh);
  const inside = childrenOf(layout, parent);
  const needRight = Math.max(...inside.map((item) => item.x + item.w)) + PAD;
  const needBottom = Math.max(...inside.map((item) => item.y + item.h)) + PAD;
  grow(layout, parent, needRight - (above.x + above.w), needBottom - (above.y + above.h));
}

/** First free spot inside a frame, else a new row below, growing the frame. */
function place(layout: GraphLayout, frame: number, w: number, h: number): { x: number; y: number } {
  const box = layout.frames[frame] as FrameBox;
  const siblings = childrenOf(layout, frame);
  const left = box.x + PAD;
  const top = box.y + HEADER + PAD;
  const candidates = [
    { x: left, y: top },
    ...siblings.flatMap((item) => [
      { x: item.x + item.w + GAP, y: item.y },
      { x: left, y: item.y + item.h + GAP },
    ]),
  ].sort((a, b) => a.y - b.y || a.x - b.x);
  const free = candidates.find((spot) => {
    if (spot.x + w > box.x + box.w - PAD || spot.y + h > box.y + box.h - PAD) return false;
    const claim = { x: spot.x - GAP + 1, y: spot.y - GAP + 1, w: w + 2 * GAP - 2, h: h + 2 * GAP - 2 };
    return !siblings.some((item) => overlaps(claim, item));
  });
  if (free) return free;
  const y = siblings.length ? Math.max(...siblings.map((item) => item.y + item.h)) + GAP : top;
  return { x: left, y };
}

function fit(layout: GraphLayout, frame: number, spot: { x: number; y: number }, w: number, h: number): void {
  const box = layout.frames[frame] as FrameBox;
  grow(layout, frame, spot.x + w + PAD - (box.x + box.w), spot.y + h + PAD - (box.y + box.h));
}

/** Applies a new file list while keeping every surviving card where it was. */
export function updateLayout(previous: GraphLayout, files: readonly LayoutInput[]): GraphLayout {
  const wanted = new Map(files.map((file) => [file.path, file]));
  const out: GraphLayout = {
    frames: previous.frames.map((frame) => ({ ...frame })),
    files: previous.files
      .filter((file) => wanted.has(file.path))
      .map((file) => ({ ...file, boundary: (wanted.get(file.path) as LayoutInput).boundary })),
  };
  const known = new Set(out.files.map((file) => file.path));
  const added = new Map<string, LayoutInput[]>();
  for (const file of files) {
    if (known.has(file.path)) continue;
    const dir = dirOf(file.path);
    const group = added.get(dir);
    if (group) group.push(file);
    else added.set(dir, [file]);
  }
  for (const dir of [...added.keys()].sort()) {
    const group = (added.get(dir) as LayoutInput[]).sort((a, b) => a.path.localeCompare(b.path));
    let frame = out.frames.findIndex((item) => item.path === dir);
    if (frame < 0) {
      let parent = 0;
      for (let at = dir; at; at = dirOf(at)) {
        const found = out.frames.findIndex((item) => item.path === at);
        if (found >= 0) {
          parent = found;
          break;
        }
      }
      const above = out.frames[parent] as FrameBox;
      const w = CARD_W + PAD * 2;
      const h = HEADER + PAD * 2 + CARD_H;
      const spot = place(out, parent, w, h);
      frame = out.frames.length;
      out.frames.push({
        path: dir,
        label: frameLabel(dir, above.path),
        parent,
        depth: above.depth + 1,
        ...spot,
        w,
        h,
      });
      fit(out, parent, spot, w, h);
    }
    for (const file of group) {
      const spot = place(out, frame, CARD_W, CARD_H);
      out.files.push({
        path: file.path,
        label: baseOf(file.path),
        frame,
        boundary: file.boundary,
        ...spot,
        w: CARD_W,
        h: CARD_H,
      });
      fit(out, frame, spot, CARD_W, CARD_H);
    }
  }
  return out;
}
