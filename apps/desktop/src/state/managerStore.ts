import { create } from "zustand";
import type { ApprovalEntry, ManagerSummaryResult, RunListParams, RunSummary } from "../generated/protocol";
import type { MethodTypes, UpdateEnvelope } from "../ipc/client";
import type { HostClient } from "../ipc/host";

type ManagerEvent = Extract<UpdateEnvelope, {
  method: "schedules/changed" | "runs/changed" | "approvals/changed";
}>;

export function createManagerStore() {
  let summaryRequest = 0;
  let runRequest = 0;
  let filter: RunListParams | undefined;
  const deciding = new Set<string>();
  const decided = new Map<string, string>();
  return create<{
    summary?: ManagerSummaryResult;
    summaryFailed: boolean;
    pendingCount: number;
    scheduleRevision: number;
    runRevision: number;
    approvalsRevision: number;
    runs?: RunSummary[];
    runsFailed: boolean;
    destination?: { target: "manager" | "approvals" | "attention"; revision: number };
    refreshSummary(host: HostClient): Promise<void>;
    refreshRuns(host: HostClient, params?: RunListParams): Promise<void>;
    handleEvent(host: HostClient, event: ManagerEvent): void;
    navigate(target: unknown): boolean;
    decide(host: HostClient, approval: ApprovalEntry, decision: MethodTypes["approvals/decide"]["params"]["decision"]):
      Promise<MethodTypes["approvals/decide"]["result"] | undefined>;
  }>()((set, get) => ({
    summaryFailed: false,
    pendingCount: 0,
    scheduleRevision: 0,
    runRevision: 0,
    approvalsRevision: 0,
    runsFailed: false,
    async refreshSummary(host) {
      const request = ++summaryRequest;
      set({ summaryFailed: false });
      try {
        const summary = await host.call("manager/summary", {});
        if (request === summaryRequest) {
          set({ summary, pendingCount: summary.counts_by_state.needs_approval ?? 0 });
        }
      } catch {
        if (request === summaryRequest) set({ summaryFailed: true });
      }
    },
    async refreshRuns(host, params) {
      const request = ++runRequest;
      if (params && (filter?.state !== params.state || filter?.schedule_id !== params.schedule_id)) {
        set({ runs: undefined });
      }
      filter = params ?? filter ?? {};
      set({ runsFailed: false });
      try {
        const result = await host.call("run/list", filter);
        if (request === runRequest) set({ runs: result.runs });
      } catch {
        if (request === runRequest) set({ runs: undefined, runsFailed: true });
      }
    },
    handleEvent(host, event) {
      switch (event.method) {
        case "schedules/changed":
          set((state) => ({ scheduleRevision: state.scheduleRevision + 1 }));
          break;
        case "runs/changed":
          set((state) => ({ runRevision: state.runRevision + 1 }));
          if (filter) void get().refreshRuns(host);
          break;
        case "approvals/changed":
          set((state) => ({
            pendingCount: event.params.pending_count,
            approvalsRevision: state.approvalsRevision + 1,
          }));
          if (filter) void get().refreshRuns(host);
          break;
      }
      void get().refreshSummary(host);
    },
    navigate(target) {
      if (target !== "manager" && target !== "approvals" && target !== "attention") return false;
      set((state) => ({ destination: { target, revision: (state.destination?.revision ?? 0) + 1 } }));
      return true;
    },
    async decide(host, approval, decision) {
      if (deciding.has(approval.run_id) || decided.get(approval.run_id) === approval.action_key) return;
      deciding.add(approval.run_id);
      try {
        const result = await host.call("approvals/decide", {
          run_id: approval.run_id,
          action_key: approval.action_key,
          decision,
        });
        decided.set(approval.run_id, approval.action_key);
        return result;
      } finally {
        deciding.delete(approval.run_id);
      }
    },
  }));
}

export const useManagerStore = createManagerStore();
