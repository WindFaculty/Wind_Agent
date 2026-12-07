import { create } from "zustand";

export type AppView = "workspace" | "review" | "history" | "models" | "settings";

export interface ReviewTarget {
  workspaceId?: string;
  changesetId?: string;
  turnId?: string;
  sessionId?: string;
}

export interface UiStoreState {
  view: AppView;
  reviewTarget: ReviewTarget | null;
  setView(view: AppView): void;
  openReview(target: ReviewTarget): void;
}

export const useUiStore = create<UiStoreState>()((set) => ({
  view: "workspace",
  reviewTarget: null,

  setView(view) {
    set({ view });
  },

  openReview(target) {
    set({ view: "review", reviewTarget: target });
  },
}));
