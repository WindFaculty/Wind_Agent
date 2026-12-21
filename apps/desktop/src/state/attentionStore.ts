import { create } from "zustand";
import {
  MAX_ATTENTION_RUNS,
  applyChangeToSnapshot,
  buildAttentionItems,
  buildSuggestionItems,
  buildTriggerResultItems,
  coordinatorDecisions,
  isOrchApproval,
  snapshotFromDetail,
  type AttentionItem,
  type CoordinatorDecision,
  type RunSnapshot,
  type SuggestionAttentionItem,
  type TriggerResultAttentionItem,
} from "../features/attention/attentionModel";
import type {
  ApprovalEntry,
  LookAroundReport,
  OrchApprovalDecision,
  OrchAttentionItem,
  OrchGate,
  OrchMessage,
  OrchUpdateNotification,
} from "../generated/protocol";
import type { HostClient } from "../ipc/host";

export interface AttentionConflict {
  key: string;
  label: string;
  text: string;
}

function derive(
  snapshots: Record<string, RunSnapshot>,
  approvals: ApprovalEntry[],
  reports: LookAroundReport[],
  attentionItems: OrchAttentionItem[],
): {
  items: AttentionItem[];
  decisions: CoordinatorDecision[];
  suggestions: SuggestionAttentionItem[];
  triggerResults: TriggerResultAttentionItem[];
} {
  return {
    items: buildAttentionItems(snapshots, approvals),
    decisions: coordinatorDecisions(snapshots),
    suggestions: buildSuggestionItems(reports),
    triggerResults: buildTriggerResultItems(attentionItems),
  };
}

export interface AttentionState {
  snapshots: Record<string, RunSnapshot>;
  approvals: ApprovalEntry[];
  items: AttentionItem[];
  decisions: CoordinatorDecision[];
  reports: LookAroundReport[];
  suggestions: SuggestionAttentionItem[];
  attentionItems: OrchAttentionItem[];
  triggerResults: TriggerResultAttentionItem[];
  loaded: boolean;
  failed: boolean;
  conflicts: Record<string, AttentionConflict>;
  refresh(host: HostClient): Promise<void>;
  refreshApprovals(host: HostClient): Promise<void>;
  applyOrchUpdate(host: HostClient, notification: OrchUpdateNotification): void;
  applyApprovalsChanged(host: HostClient): void;
  applyLookAroundChanged(host: HostClient): void;
  refreshLookAround(host: HostClient): Promise<void>;
  refreshAttentionItems(host: HostClient): Promise<void>;
  dismissSuggestion(host: HostClient, item: SuggestionAttentionItem): Promise<void>;
  dismissTriggerResult(host: HostClient, item: TriggerResultAttentionItem): Promise<void>;
  resolveGate(
    host: HostClient,
    gateId: string,
    resolution: string,
    requestId: string,
  ): Promise<OrchGate>;
  replyQuestion(
    host: HostClient,
    messageId: string,
    body: string,
    requestId: string,
  ): Promise<OrchMessage>;
  decideApproval(
    host: HostClient,
    message: OrchMessage,
    decision: OrchApprovalDecision,
    body: string,
    requestId: string,
  ): Promise<OrchMessage>;
  recordConflict(key: string, label: string, text: string): void;
  dismissConflict(key: string): void;
  reset(): void;
}

const initial = {
  snapshots: {},
  approvals: [],
  items: [],
  decisions: [],
  reports: [] as LookAroundReport[],
  suggestions: [] as SuggestionAttentionItem[],
  attentionItems: [] as OrchAttentionItem[],
  triggerResults: [] as TriggerResultAttentionItem[],
  loaded: false,
  failed: false,
  conflicts: {},
} satisfies Partial<AttentionState>;

export function createAttentionStore() {
  let refreshRequest = 0;
  let approvalsRequest = 0;
  let lookAroundRequest = 0;
  let attentionRequest = 0;
  let refreshing = false;
  let refreshQueued = false;
  let queuedHost: HostClient | undefined;

  return create<AttentionState>()((set, get) => {
    function scheduleRefresh(host: HostClient) {
      if (refreshing) {
        refreshQueued = true;
        queuedHost = host;
        return;
      }
      refreshing = true;
      void get()
        .refresh(host)
        .finally(() => {
          refreshing = false;
          if (refreshQueued) {
            refreshQueued = false;
            const next = queuedHost;
            queuedHost = undefined;
            if (next) scheduleRefresh(next);
          }
        });
    }

    function upsertSnapshot(
      runId: string,
      change: Parameters<typeof applyChangeToSnapshot>[1],
    ) {
      const state = get();
      const snapshot = state.snapshots[runId];
      if (!snapshot) return;
      const next = applyChangeToSnapshot(snapshot, change);
      if (!next) return;
      const snapshots = { ...state.snapshots, [runId]: next };
      set({
        snapshots,
        ...derive(snapshots, state.approvals, state.reports, state.attentionItems),
      });
    }

    async function loadLookAround(host: HostClient): Promise<LookAroundReport[]> {
      try {
        const result = await host.call("look_around/list", {});
        return [...(result?.reports ?? [])].sort(
          (left, right) =>
            right.created_ms - left.created_ms || left.id.localeCompare(right.id),
        );
      } catch {
        return [];
      }
    }

    async function loadAttentionItems(host: HostClient): Promise<OrchAttentionItem[]> {
      try {
        const result = await host.call("orch/attention.list", {});
        return [...(result?.items ?? [])];
      } catch {
        return [];
      }
    }

    return {
      ...initial,

      async refresh(host) {
        const request = ++refreshRequest;
        set({ failed: false });
        try {
          const [runsResult, approvalsResult, reports, attentionItems] = await Promise.all([
            host.call("orch/run.list", {}),
            host.call("approvals/list", {}),
            loadLookAround(host),
            loadAttentionItems(host),
          ]);
          const runs = [...runsResult.runs]
            .sort(
              (left, right) =>
                right.updated_ms - left.updated_ms || left.id.localeCompare(right.id),
            )
            .slice(0, MAX_ATTENTION_RUNS);
          const snapshots: Record<string, RunSnapshot> = {};
          await Promise.all(
            runs.map(async (run) => {
              try {
                const [detail, messages] = await Promise.all([
                  host.call("orch/run.get", { run_id: run.id }),
                  host.call("orch/message.list", { run_id: run.id }),
                ]);
                snapshots[run.id] = snapshotFromDetail(detail, messages.messages);
              } catch {
                // A Run that vanished or failed to load is skipped; the rest still show.
              }
            }),
          );
          if (request !== refreshRequest) return;
          const approvals = approvalsResult.approvals.filter(isOrchApproval);
          set({
            snapshots,
            approvals,
            reports,
            attentionItems,
            loaded: true,
            failed: false,
            ...derive(snapshots, approvals, reports, attentionItems),
          });
        } catch {
          if (request === refreshRequest) set({ failed: true });
        }
      },

      async refreshApprovals(host) {
        const request = ++approvalsRequest;
        try {
          const result = await host.call("approvals/list", {});
          if (request !== approvalsRequest) return;
          const approvals = result.approvals.filter(isOrchApproval);
          set((state) => ({
            approvals,
            ...derive(state.snapshots, approvals, state.reports, state.attentionItems),
          }));
        } catch {
          // Keep the previous approvals; the next event or refresh retries.
        }
      },

      applyOrchUpdate(host, notification) {
        const state = get();
        if (!state.loaded) return;
        const change = notification.change;
        if (
          change.type === "dispatch_upserted" &&
          (change.dispatch.state === "completed" ||
            change.dispatch.state === "failed" ||
            change.dispatch.state === "circuit_broken")
        ) {
          void get().refreshAttentionItems(host);
        }
        const snapshot = state.snapshots[notification.run_id];
        if (snapshot) {
          upsertSnapshot(notification.run_id, notification.change);
          return;
        }
        if (
          change.type === "run_upserted" ||
          change.type === "message_added" ||
          change.type === "gate_upserted"
        ) {
          scheduleRefresh(host);
        }
      },

      applyApprovalsChanged(host) {
        if (!get().loaded) return;
        void get().refreshApprovals(host);
      },

      applyLookAroundChanged(host) {
        if (!get().loaded) return;
        void get().refreshLookAround(host);
      },

      async refreshLookAround(host) {
        const request = ++lookAroundRequest;
        const reports = await loadLookAround(host);
        if (request !== lookAroundRequest) return;
        set((state) => ({
          reports,
          ...derive(state.snapshots, state.approvals, reports, state.attentionItems),
        }));
      },

      async refreshAttentionItems(host) {
        const request = ++attentionRequest;
        const attentionItems = await loadAttentionItems(host);
        if (request !== attentionRequest) return;
        set((state) => ({
          attentionItems,
          ...derive(state.snapshots, state.approvals, state.reports, attentionItems),
        }));
      },

      async dismissSuggestion(host, item) {
        const result = await host.call("look_around/dismiss", { report_id: item.reportId });
        const state = get();
        const reports = state.reports.map((report) =>
          report.id === item.reportId
            ? { ...report, dismissed_ms: result.dismissed_ms }
            : report,
        );
        set({
          reports,
          ...derive(state.snapshots, state.approvals, reports, state.attentionItems),
        });
      },

      async dismissTriggerResult(host, item) {
        const result = await host.call("orch/attention.dismiss", { item_id: item.id });
        const state = get();
        const attentionItems = state.attentionItems.map((entry) =>
          entry.id === item.id ? { ...entry, dismissed_ms: result.dismissed_ms } : entry,
        );
        set({
          attentionItems,
          ...derive(state.snapshots, state.approvals, state.reports, attentionItems),
        });
      },

      async resolveGate(host, gateId, resolution, requestId) {
        const result = await host.call("orch/gate.resolve", {
          gate_id: gateId,
          resolution,
          request_id: requestId,
        });
        upsertSnapshot(result.gate.run_id, { type: "gate_upserted", gate: result.gate });
        scheduleRefresh(host);
        return result.gate;
      },

      async replyQuestion(host, messageId, body, requestId) {
        const result = await host.call("orch/message.reply", {
          message_id: messageId,
          body,
          request_id: requestId,
        });
        upsertSnapshot(result.message.run_id, {
          type: "message_added",
          message: result.message,
        });
        scheduleRefresh(host);
        return result.message;
      },

      async decideApproval(host, message, decision, body, requestId) {
        const result = await host.call("orch/message.reply", {
          message_id: message.id,
          body,
          request_id: requestId,
          decision,
        });
        const dispatchId = message.dispatch_id;
        const state = get();
        const approvals = state.approvals.filter((entry) => {
          if (entry.run_id !== message.run_id) return true;
          if (dispatchId) return entry.dispatch_id !== dispatchId;
          return true;
        });
        set({
          approvals,
          ...derive(state.snapshots, approvals, state.reports, state.attentionItems),
        });
        upsertSnapshot(result.message.run_id, {
          type: "message_added",
          message: result.message,
        });
        scheduleRefresh(host);
        return result.message;
      },

      recordConflict(key, label, text) {
        set((state) => ({ conflicts: { ...state.conflicts, [key]: { key, label, text } } }));
      },

      dismissConflict(key) {
        set((state) => {
          const conflicts = { ...state.conflicts };
          delete conflicts[key];
          return { conflicts };
        });
      },

      reset() {
        refreshRequest += 1;
        approvalsRequest += 1;
        lookAroundRequest += 1;
        attentionRequest += 1;
        refreshing = false;
        refreshQueued = false;
        queuedHost = undefined;
        set({
          ...initial,
          snapshots: {},
          approvals: [],
          items: [],
          decisions: [],
          reports: [],
          suggestions: [],
          attentionItems: [],
          triggerResults: [],
          conflicts: {},
        });
      },
    };
  });
}

export const useAttentionStore = createAttentionStore();
