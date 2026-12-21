import { create } from "zustand";
import type {
  OrchChange,
  OrchDispatch,
  OrchGate,
  OrchMessage,
  OrchRun,
  OrchTask,
  OrchUpdateNotification,
} from "../generated/protocol";
import type { HostClient } from "../ipc/host";

/** Full snapshot of one Run plus its messages, rebuilt on `orch/run.get`. */
export interface OrchRunDetail {
  run: OrchRun;
  tasks: Record<string, OrchTask>;
  dispatches: Record<string, OrchDispatch>;
  gates: Record<string, OrchGate>;
  messages: OrchMessage[];
}

export interface ApplyResult {
  detail: OrchRunDetail;
  /** A row of this Run references a parent the detail does not have yet. */
  orphan: boolean;
  changed: boolean;
}

/** Applies one `orch/update` change to a hydrated Run detail (pure upsert). */
export function applyOrchChange(detail: OrchRunDetail, change: OrchChange): ApplyResult {
  switch (change.type) {
    case "run_upserted": {
      if (change.run.id !== detail.run.id) return { detail, orphan: false, changed: false };
      return { detail: { ...detail, run: change.run }, orphan: false, changed: true };
    }
    case "task_upserted": {
      const task = change.task;
      if (task.run_id !== detail.run.id) return { detail, orphan: false, changed: false };
      return {
        detail: { ...detail, tasks: { ...detail.tasks, [task.id]: task } },
        orphan: false,
        changed: true,
      };
    }
    case "dispatch_upserted": {
      const dispatch = change.dispatch;
      if (dispatch.run_id !== detail.run.id) return { detail, orphan: false, changed: false };
      return {
        detail: { ...detail, dispatches: { ...detail.dispatches, [dispatch.id]: dispatch } },
        orphan: !detail.tasks[dispatch.task_id],
        changed: true,
      };
    }
    case "message_added": {
      const message = change.message;
      if (message.run_id !== detail.run.id) return { detail, orphan: false, changed: false };
      const exists = detail.messages.some((item) => item.id === message.id);
      const messages = exists
        ? detail.messages.map((item) => (item.id === message.id ? message : item))
        : [...detail.messages, message];
      return { detail: { ...detail, messages }, orphan: false, changed: true };
    }
    case "gate_upserted": {
      const gate = change.gate;
      if (gate.run_id !== detail.run.id) return { detail, orphan: false, changed: false };
      return {
        detail: { ...detail, gates: { ...detail.gates, [gate.id]: gate } },
        orphan: !detail.tasks[gate.task_id],
        changed: true,
      };
    }
    default:
      return { detail, orphan: true, changed: false };
  }
}

function changeUpdatedMs(change: OrchChange): number | undefined {
  switch (change.type) {
    case "run_upserted":
      return change.run.updated_ms;
    case "task_upserted":
      return change.task.updated_ms;
    case "dispatch_upserted":
      return change.dispatch.updated_ms;
    case "message_added":
      return change.message.created_ms;
    case "gate_upserted":
      return change.gate.resolved_ms ?? change.gate.created_ms;
    default:
      return undefined;
  }
}

export function detailFromSnapshot(
  snapshot: { run: OrchRun; tasks: OrchTask[]; dispatches: OrchDispatch[]; gates: OrchGate[] },
  messages: OrchMessage[],
): OrchRunDetail {
  return {
    run: snapshot.run,
    tasks: Object.fromEntries(snapshot.tasks.map((task) => [task.id, task])),
    dispatches: Object.fromEntries(snapshot.dispatches.map((dispatch) => [dispatch.id, dispatch])),
    gates: Object.fromEntries(snapshot.gates.map((gate) => [gate.id, gate])),
    messages,
  };
}

/** Replays buffered changes on top of a snapshot; returns the merged detail. */
export function replayChanges(detail: OrchRunDetail, changes: OrchChange[]): { detail: OrchRunDetail; orphan: boolean } {
  let current = detail;
  let orphan = false;
  for (const change of changes) {
    const result = applyOrchChange(current, change);
    current = result.detail;
    orphan = orphan || result.orphan;
  }
  return { detail: current, orphan };
}

export interface OrchestrationState {
  runs?: OrchRun[];
  runsFailed: boolean;
  detailRunId?: string;
  detail?: OrchRunDetail;
  detailLoading: boolean;
  detailFailed: boolean;
  /** Changes for the open Run that arrived while its snapshot was loading. */
  pending: OrchChange[];
  refreshRuns(host: HostClient): Promise<void>;
  openRun(host: HostClient, runId: string): Promise<void>;
  closeRun(): void;
  resync(host: HostClient, runId: string): Promise<void>;
  applyUpdate(host: HostClient, notification: OrchUpdateNotification): void;
  reset(): void;
}

const initial = {
  runs: undefined,
  runsFailed: false,
  detailRunId: undefined,
  detail: undefined,
  detailLoading: false,
  detailFailed: false,
  pending: [],
} satisfies Partial<OrchestrationState>;

export function createOrchestrationStore() {
  let runsRequest = 0;
  let detailRequest = 0;
  let resyncing = false;
  let resyncQueued = false;

  async function loadDetail(host: HostClient, runId: string): Promise<OrchRunDetail> {
    const [snapshot, messages] = await Promise.all([
      host.call("orch/run.get", { run_id: runId }),
      host.call("orch/message.list", { run_id: runId }),
    ]);
    return detailFromSnapshot(snapshot, messages.messages);
  }

  return create<OrchestrationState>()((set, get) => ({
    ...initial,

    async refreshRuns(host) {
      const request = ++runsRequest;
      set({ runsFailed: false });
      try {
        const result = await host.call("orch/run.list", {});
        if (request === runsRequest) set({ runs: result.runs });
      } catch {
        if (request === runsRequest) set({ runsFailed: true });
      }
    },

    async openRun(host, runId) {
      const request = ++detailRequest;
      resyncing = false;
      resyncQueued = false;
      set({
        detailRunId: runId,
        detail: undefined,
        detailLoading: true,
        detailFailed: false,
        pending: [],
      });
      try {
        const snapshot = await loadDetail(host, runId);
        if (request !== detailRequest) return;
        const { detail, orphan } = replayChanges(snapshot, get().pending);
        set({ detail, detailLoading: false, pending: [], detailFailed: false });
        if (orphan) void get().resync(host, runId);
      } catch {
        if (request !== detailRequest) return;
        set({ detailLoading: false, detailFailed: true });
      }
    },

    closeRun() {
      detailRequest += 1;
      resyncing = false;
      resyncQueued = false;
      set({
        detailRunId: undefined,
        detail: undefined,
        detailLoading: false,
        detailFailed: false,
        pending: [],
      });
    },

    async resync(host, runId) {
      if (get().detailRunId !== runId) return;
      if (resyncing) {
        resyncQueued = true;
        return;
      }
      resyncing = true;
      const request = ++detailRequest;
      set({ detailLoading: true, detailFailed: false });
      try {
        const snapshot = await loadDetail(host, runId);
        if (request !== detailRequest || get().detailRunId !== runId) {
          resyncing = false;
          return;
        }
        const { detail, orphan } = replayChanges(snapshot, get().pending);
        resyncing = false;
        set({ detail, detailLoading: false, pending: [], detailFailed: false });
        if (resyncQueued) {
          resyncQueued = false;
          void get().resync(host, runId);
        } else if (orphan) {
          void get().resync(host, runId);
        }
      } catch {
        if (request !== detailRequest || get().detailRunId !== runId) {
          resyncing = false;
          return;
        }
        resyncing = false;
        const current = get().detail;
        if (current) {
          // Keep the last good detail, apply what arrived while resyncing.
          const { detail } = replayChanges(current, get().pending);
          set({ detail, pending: [], detailLoading: false, detailFailed: true });
        } else {
          set({ detailLoading: false, detailFailed: true });
        }
        if (resyncQueued) {
          resyncQueued = false;
          void get().resync(host, runId);
        }
      }
    },

    applyUpdate(host, notification) {
      const { run_id, change } = notification;
      const stamp = changeUpdatedMs(change);
      if (change.type === "run_upserted") {
        const run = change.run;
        set((state) => {
          if (!state.runs) return {};
          const exists = state.runs.some((item) => item.id === run.id);
          return {
            runs: exists
              ? state.runs.map((item) => (item.id === run.id ? run : item))
              : [...state.runs, run],
          };
        });
      }
      if (stamp !== undefined) {
        set((state) => {
          if (!state.runs?.some((item) => item.id === run_id)) return {};
          return {
            runs: state.runs.map((item) =>
              item.id === run_id ? { ...item, updated_ms: Math.max(item.updated_ms, stamp) } : item,
            ),
          };
        });
      }
      const state = get();
      if (state.runs && !state.runs.some((item) => item.id === run_id)) {
        // A Run not in the list yet (e.g. created while the list was stale).
        void get().refreshRuns(host);
      }
      if (state.detailRunId !== run_id) return;
      if (state.detail && !state.detailLoading) {
        const result = applyOrchChange(state.detail, change);
        if (result.changed) set({ detail: result.detail });
        if (result.orphan) void get().resync(host, run_id);
      } else {
        set((current) => ({ pending: [...current.pending, change] }));
      }
    },

    reset() {
      runsRequest += 1;
      detailRequest += 1;
      resyncing = false;
      resyncQueued = false;
      set({ ...initial });
    },
  }));
}

export const useOrchestrationStore = createOrchestrationStore();
