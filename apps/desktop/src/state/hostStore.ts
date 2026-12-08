import { create } from "zustand";
import type { HostStatusResult, HostUpdate, Profile, RecoveryProgress } from "../generated/protocol";

export type HostPhase = "starting" | "ready" | "disconnected";

export interface OllamaPullState {
  model: string;
  completed: number;
  total: number;
  status: string;
}

export interface HostStoreState {
  phase: HostPhase;
  mode?: "tauri" | "mock";
  version?: string;
  profile?: Profile;
  recovery?: RecoveryProgress;
  index?: { state: string; progress: number };
  nextSeq: number;
  catalogRevision: number;
  credentialRevision: number;
  usageRevision: number;
  ollamaPull?: OllamaPullState;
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
  catalogRevision: 0,
  credentialRevision: 0,
  usageRevision: 0,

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
      profile: status.profile,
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
      if (update.type === "catalog_changed") {
        return { nextSeq: seq + 1, catalogRevision: state.catalogRevision + 1 };
      }
      if (update.type === "credential_changed") {
        return { nextSeq: seq + 1, credentialRevision: state.credentialRevision + 1 };
      }
      if (update.type === "usage_recorded") {
        return { nextSeq: seq + 1, usageRevision: state.usageRevision + 1 };
      }
      if (update.type === "ollama_pull") {
        return {
          nextSeq: seq + 1,
          ollamaPull: {
            model: update.model,
            completed: update.completed,
            total: update.total,
            status: update.status,
          },
        };
      }
      return { nextSeq: seq + 1 };
    });
  },

  disconnected(error) {
    set({ phase: "disconnected", error });
  },
}));
