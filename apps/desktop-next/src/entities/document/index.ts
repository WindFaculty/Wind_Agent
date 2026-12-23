import { create } from "zustand";
import { baseName } from "@/shared/lib/format";

/** Something the viewer can show. */
export type Doc =
  | { id: string; title: string; kind: "markdown"; text: string }
  | { id: string; title: string; kind: "blob"; blobId: string }
  | { id: string; title: string; kind: "file"; workspaceId: string; path: string };

export const fileDoc = (workspaceId: string, path: string): Doc => ({
  id: `file:${workspaceId}:${path}`,
  title: baseName(path),
  kind: "file",
  workspaceId,
  path,
});

/** Places with tabs of their own: beside the chat, and the two halves of the Files page. */
export type Area = "agent" | "left" | "right";
interface Tabs {
  docs: Doc[];
  current: string | undefined;
}

interface OpenDocs {
  areas: Record<Area, Tabs>;
  open(area: Area, doc: Doc): void;
  select(area: Area, id: string): void;
  close(area: Area, id: string): void;
  clear(area?: Area): void;
}

const EMPTY: Tabs = { docs: [], current: undefined };
const NONE = { agent: EMPTY, left: EMPTY, right: EMPTY };

export function opened({ docs }: Tabs, doc: Doc): Tabs {
  const at = docs.findIndex((other) => other.id === doc.id);
  return { docs: at < 0 ? [...docs, doc] : docs.with(at, doc), current: doc.id };
}

/** Closing the tab on screen shows the one that takes its place. */
export function closed({ docs, current }: Tabs, id: string): Tabs {
  const at = docs.findIndex((doc) => doc.id === id);
  const left = docs.filter((doc) => doc.id !== id);
  return { docs: left, current: current === id ? left[Math.min(at, left.length - 1)]?.id : current };
}

export const useDocs = create<OpenDocs>()((set) => {
  const change = (area: Area, to: (tabs: Tabs) => Tabs) =>
    set(({ areas }) => ({ areas: { ...areas, [area]: to(areas[area]) } }));
  return {
    areas: NONE,
    open: (area, doc) => change(area, (tabs) => opened(tabs, doc)),
    select: (area, id) => change(area, (tabs) => ({ ...tabs, current: id })),
    close: (area, id) => change(area, (tabs) => closed(tabs, id)),
    clear: (area) => (area ? change(area, () => EMPTY) : set({ areas: NONE })),
  };
});
