import { create } from "zustand";

/** Something the viewer can show. Files join when `file.read` is served. */
export type Doc =
  | { id: string; title: string; kind: "markdown"; text: string }
  | { id: string; title: string; kind: "blob"; blobId: string };

interface OpenDocs {
  docs: Doc[];
  current: string | undefined;
  open(doc: Doc): void;
  select(id: string): void;
  close(id: string): void;
}

export const useDocs = create<OpenDocs>()((set) => ({
  docs: [],
  current: undefined,
  open: (doc) =>
    set(({ docs }) => ({
      docs: docs.some((other) => other.id === doc.id)
        ? docs.map((other) => (other.id === doc.id ? doc : other))
        : [...docs, doc],
      current: doc.id,
    })),
  select: (id) => set({ current: id }),
  close: (id) =>
    set(({ docs, current }) => {
      const at = docs.findIndex((doc) => doc.id === id);
      const left = docs.filter((doc) => doc.id !== id);
      return { docs: left, current: current === id ? left[Math.min(at, left.length - 1)]?.id : current };
    }),
}));
