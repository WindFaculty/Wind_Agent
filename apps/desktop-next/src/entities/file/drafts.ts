import { create } from "zustand";
import type { FileVersion } from "@/shared/api";

export interface Draft {
  text: string;
  /** Version the edit started from. */
  base: FileVersion;
}

interface Drafts {
  /** Edits not saved yet, by document id. They outlive the tab. */
  drafts: Record<string, Draft>;
  put(id: string, draft: Draft): void;
  drop(id: string): void;
}

export const useDrafts = create<Drafts>()((set) => ({
  drafts: {},
  put: (id, draft) => set(({ drafts }) => ({ drafts: { ...drafts, [id]: draft } })),
  drop: (id) =>
    set(({ drafts }) => ({ drafts: Object.fromEntries(Object.entries(drafts).filter(([key]) => key !== id)) })),
}));

if (typeof window !== "undefined")
  window.addEventListener("beforeunload", (event) => {
    if (Object.keys(useDrafts.getState().drafts).length > 0) event.preventDefault();
  });
