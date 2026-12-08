import { create } from "zustand";
import type {
  BrowserRunInfo,
  BrowserRunState,
  BrowserStatusResult,
  BrowserUpdate,
} from "../generated/protocol";
import type { HostClient } from "../ipc/host";
import type { BrowserStep, BrowserStepRecord } from "./sessionStore";

export interface SessionBrowserState {
  runId?: string;
  url?: string;
  title?: string;
  frame?: string;
  state?: BrowserRunState;
  steps: BrowserStepRecord[];
}

export interface BrowserStoreState {
  bySession: Record<string, SessionBrowserState>;
  status: BrowserStatusResult | null;
  loadingStatus: boolean;
  statusError?: string;
  profileOpening: boolean;
  profileError?: string;
  applyBrowserUpdate(update: BrowserUpdate): void;
  applyBrowserStep(sessionId: string, seq: number, step: BrowserStep): void;
  syncStepsFromSession(sessionId: string, steps: readonly BrowserStepRecord[]): void;
  transitionRunState(sessionId: string, nextState: BrowserRunState, runId?: string): void;
  loadStatus(host: HostClient): Promise<BrowserStatusResult>;
  openProfile(host: HostClient): Promise<void>;
  takeover(host: HostClient, sessionId: string, runId: string): Promise<void>;
  resume(host: HostClient, sessionId: string, runId: string): Promise<void>;
  stop(host: HostClient, sessionId: string, runId: string): Promise<void>;
}

function emptyBrowserSession(): SessionBrowserState {
  return { steps: [] };
}

function isRunActive(state: BrowserRunState): boolean {
  return state === "running" || state === "waiting_owner" || state === "paused";
}

function updateRunsStatus(
  status: BrowserStatusResult | null,
  sessionId: string,
  runId: string,
  nextState: BrowserRunState,
  url?: string,
): BrowserStatusResult | null {
  if (!status) return status;
  const index = status.runs.findIndex((entry) => entry.run_id === runId);
  const runs: BrowserRunInfo[] =
    index === -1
      ? [
          {
            run_id: runId,
            session_id: sessionId,
            state: nextState,
            ...(url === undefined ? {} : { url }),
          },
          ...status.runs,
        ]
      : status.runs.map((entry, idx) =>
          idx === index
            ? {
                ...entry,
                state: nextState,
                ...(url === undefined ? {} : { url }),
              }
            : entry,
        );
  return {
    ...status,
    running: runs.some((entry) => isRunActive(entry.state)),
    runs,
  };
}

function mergeSteps(
  existing: readonly BrowserStepRecord[],
  incoming: readonly BrowserStepRecord[],
): BrowserStepRecord[] {
  if (incoming.length === 0) return [...existing];
  const bySeq = new Map<number, BrowserStepRecord>();
  for (const record of existing) bySeq.set(record.seq, record);
  let changed = false;
  for (const record of incoming) {
    if (!bySeq.has(record.seq)) {
      bySeq.set(record.seq, record);
      changed = true;
    }
  }
  if (!changed) return [...existing];
  return [...bySeq.values()].sort((left, right) => left.seq - right.seq);
}

export function createBrowserStore() {
  return create<BrowserStoreState>()((set, get) => ({
    bySession: {},
    status: null,
    loadingStatus: false,
    profileOpening: false,

    applyBrowserUpdate(update) {
      set((store) => {
        const current = store.bySession[update.session_id] ?? emptyBrowserSession();
        const runChanged = current.runId !== undefined && current.runId !== update.run_id;
        const nextSession: SessionBrowserState = {
          ...current,
          runId: update.run_id,
          url: update.url,
          ...(update.title !== undefined
            ? { title: update.title }
            : runChanged
              ? { title: undefined }
              : {}),
          ...(update.frame !== undefined
            ? { frame: update.frame }
            : runChanged
              ? { frame: undefined }
              : {}),
          state: update.state,
        };
        return {
          bySession: {
            ...store.bySession,
            [update.session_id]: nextSession,
          },
          status: updateRunsStatus(
            store.status,
            update.session_id,
            update.run_id,
            update.state,
            update.url,
          ),
        };
      });
    },

    applyBrowserStep(sessionId, seq, step) {
      set((store) => {
        const current = store.bySession[sessionId] ?? emptyBrowserSession();
        if (current.steps.some((entry) => entry.seq === seq)) return store;
        const steps = mergeSteps(current.steps, [{ seq, step }]);
        return {
          bySession: {
            ...store.bySession,
            [sessionId]: {
              ...current,
              runId: current.runId ?? step.run_id,
              url: current.url ?? step.url,
              steps,
            },
          },
        };
      });
    },

    syncStepsFromSession(sessionId, steps) {
      if (steps.length === 0) return;
      set((store) => {
        const current = store.bySession[sessionId] ?? emptyBrowserSession();
        const merged = mergeSteps(current.steps, steps);
        if (merged.length === current.steps.length) return store;
        const latest = merged[merged.length - 1];
        return {
          bySession: {
            ...store.bySession,
            [sessionId]: {
              ...current,
              runId: current.runId ?? latest?.step.run_id,
              url: current.url ?? latest?.step.url,
              steps: merged,
            },
          },
        };
      });
    },

    transitionRunState(sessionId, nextState, runId) {
      set((store) => {
        const current = store.bySession[sessionId];
        if (!current) return store;
        const targetRunId = runId ?? current.runId;
        if (runId !== undefined && current.runId !== undefined && current.runId !== runId) {
          return store;
        }
        return {
          bySession: {
            ...store.bySession,
            [sessionId]: {
              ...current,
              ...(targetRunId === undefined ? {} : { runId: targetRunId }),
              state: nextState,
            },
          },
          status:
            targetRunId === undefined
              ? store.status
              : updateRunsStatus(store.status, sessionId, targetRunId, nextState, current.url),
        };
      });
    },

    async loadStatus(host) {
      set({ loadingStatus: true, statusError: undefined });
      try {
        const status = await host.call("browser/status", {});
        set({ status, loadingStatus: false });
        return status;
      } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        set({ loadingStatus: false, statusError: message });
        throw error;
      }
    },

    async openProfile(host) {
      set({ profileOpening: true, profileError: undefined });
      try {
        await host.call("browser/open_profile", {});
        set({ profileOpening: false });
      } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        set({ profileOpening: false, profileError: message });
        throw error;
      }
    },

    async takeover(host, sessionId, runId) {
      await host.call("browser/takeover", { run_id: runId });
      get().transitionRunState(sessionId, "paused", runId);
    },

    async resume(host, sessionId, runId) {
      await host.call("browser/resume", { run_id: runId });
      get().transitionRunState(sessionId, "running", runId);
    },

    async stop(host, sessionId, runId) {
      await host.call("browser/stop", { run_id: runId });
      get().transitionRunState(sessionId, "closed", runId);
    },
  }));
}

export const useBrowserStore = createBrowserStore();
export type BrowserStore = ReturnType<typeof createBrowserStore>;
