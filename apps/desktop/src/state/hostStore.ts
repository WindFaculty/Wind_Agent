import { create } from "zustand";
import type { HostStatusResult, HostUpdate, RecoveryProgress } from "../generated/protocol";

export type HostPhase = "starting" | "ready" | "disconnected";

export interface HostStoreState {
  phase: HostPhase;
  mode?: "tauri" | "mock";
  version?: string;
  recovery?: RecoveryProgress;
  index?: { state: string; progress: number };
  nextSeq: number;
  error?: string;
  setPhase(phase: HostPhase): void;
  setMode(mode: "tauri" | "mock"): void;
  applyStatus(status: HostStatusResult): void;
  applyUpdate(seq: number, update: HostUpdate): void;
  disconnected(error?: string): void;
}

export const useHostStore = create<HostStoreState>()((set) => ({
  phase: "starting",
  nextSeq: 1,

  setPhase(phase) {
    set({ phase });
  },

  setMode(mode) {
    set({ mode });
  },

  applyStatus(status) {
    set({
      phase: "ready",
      version: status.version,
      recovery: status.recovery,
      index: { state: status.index.state, progress: status.index.progress },
      error: undefined,
    });
  },

  applyUpdate(seq, update) {
    set((state) => {
      if (seq < state.nextSeq) return {};
      if (update.type === "recovery_progress") {
        return {
          nextSeq: seq + 1,
          recovery: { phase: update.phase, done: update.done, total: update.total },
        };
      }
      if (update.type === "index_rebuild") {
        return {
          nextSeq: seq + 1,
          index: { state: update.state, progress: update.progress },
        };
      }
      return { nextSeq: seq + 1 };
    });
  },

  disconnected(error) {
    set({ phase: "disconnected", error });
  },
}));
