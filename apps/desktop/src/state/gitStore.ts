import { create } from "zustand";
import type {
  GitAiSessionResult,
  GitCiFailuresResult,
  GitCiFixResult,
  GitCiLogResult,
  GitCommitResult,
  GitContinueResult,
  GitGenerateCommitResult,
  GitGeneratePrResult,
  GitPushResult,
  GitStatusResult,
} from "../generated/protocol";
import type { HostClient } from "../ipc/host";

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export interface GitStoreState {
  status: Record<string, GitStatusResult | undefined>;
  commitResult: Record<string, GitCommitResult | undefined>;
  pushResult: Record<string, GitPushResult | undefined>;
  continueResult: Record<string, GitContinueResult | undefined>;
  ci: Record<string, GitCiFailuresResult | undefined>;
  ciLog: Record<string, GitCiLogResult | undefined>;
  loading: Record<string, boolean | undefined>;
  busy: Record<string, boolean | undefined>;
  generating: Record<string, boolean | undefined>;
  error: Record<string, string | undefined>;
  refresh(host: HostClient, workspaceId: string): Promise<void>;
  commit(host: HostClient, workspaceId: string, message: string): Promise<GitCommitResult>;
  push(
    host: HostClient,
    workspaceId: string,
    mode: "normal" | "force_with_lease",
    confirm?: boolean,
  ): Promise<GitPushResult>;
  continueOperation(host: HostClient, workspaceId: string): Promise<GitContinueResult>;
  generateCommit(
    host: HostClient,
    workspaceId: string,
    template?: string,
  ): Promise<GitGenerateCommitResult>;
  generatePr(
    host: HostClient,
    workspaceId: string,
    params: { base: string; current_title?: string; current_body?: string; template?: string },
  ): Promise<GitGeneratePrResult>;
  fixCommitFailure(host: HostClient, workspaceId: string): Promise<GitAiSessionResult>;
  resolveConflicts(host: HostClient, workspaceId: string): Promise<GitAiSessionResult>;
  loadCi(host: HostClient, workspaceId: string): Promise<void>;
  loadCiLog(host: HostClient, workspaceId: string, runId: string): Promise<GitCiLogResult>;
  createCiFixTask(host: HostClient, workspaceId: string, runId: string): Promise<GitCiFixResult>;
  reset(workspaceId: string): void;
}

export const useGitStore = create<GitStoreState>()((set, get) => {
  const withBusy = async <T,>(
    workspaceId: string,
    run: () => Promise<T>,
  ): Promise<T> => {
    set((state) => ({
      busy: { ...state.busy, [workspaceId]: true },
      error: { ...state.error, [workspaceId]: undefined },
    }));
    try {
      return await run();
    } catch (error) {
      set((state) => ({
        error: { ...state.error, [workspaceId]: messageOf(error) },
      }));
      throw error;
    } finally {
      set((state) => ({ busy: { ...state.busy, [workspaceId]: false } }));
    }
  };

  return {
    status: {},
    commitResult: {},
    pushResult: {},
    continueResult: {},
    ci: {},
    ciLog: {},
    loading: {},
    busy: {},
    generating: {},
    error: {},

    async refresh(host, workspaceId) {
      set((state) => ({ loading: { ...state.loading, [workspaceId]: true } }));
      try {
        const status = await host.call("git/status", { workspace_id: workspaceId });
        set((state) => ({
          status: { ...state.status, [workspaceId]: status },
          loading: { ...state.loading, [workspaceId]: false },
          error: { ...state.error, [workspaceId]: undefined },
        }));
      } catch (error) {
        set((state) => ({
          loading: { ...state.loading, [workspaceId]: false },
          error: { ...state.error, [workspaceId]: messageOf(error) },
        }));
      }
    },

    async commit(host, workspaceId, message) {
      const result = await withBusy(workspaceId, () =>
        host.call("git/commit", { workspace_id: workspaceId, message }),
      );
      set((state) => ({
        commitResult: { ...state.commitResult, [workspaceId]: result },
      }));
      await get().refresh(host, workspaceId);
      return result;
    },

    async push(host, workspaceId, mode, confirm = false) {
      const result = await withBusy(workspaceId, () =>
        host.call("git/push", { workspace_id: workspaceId, mode, confirm }),
      );
      set((state) => ({ pushResult: { ...state.pushResult, [workspaceId]: result } }));
      await get().refresh(host, workspaceId);
      return result;
    },

    async continueOperation(host, workspaceId) {
      const result = await withBusy(workspaceId, () =>
        host.call("git/continue", { workspace_id: workspaceId }),
      );
      set((state) => ({
        continueResult: { ...state.continueResult, [workspaceId]: result },
      }));
      await get().refresh(host, workspaceId);
      return result;
    },

    async generateCommit(host, workspaceId, template) {
      set((state) => ({
        generating: { ...state.generating, [workspaceId]: true },
        error: { ...state.error, [workspaceId]: undefined },
      }));
      try {
        return await host.call("git/generate_commit", {
          workspace_id: workspaceId,
          ...(template === undefined ? {} : { template }),
        });
      } catch (error) {
        set((state) => ({
          error: { ...state.error, [workspaceId]: messageOf(error) },
        }));
        throw error;
      } finally {
        set((state) => ({ generating: { ...state.generating, [workspaceId]: false } }));
      }
    },

    async generatePr(host, workspaceId, params) {
      set((state) => ({
        generating: { ...state.generating, [workspaceId]: true },
        error: { ...state.error, [workspaceId]: undefined },
      }));
      try {
        return await host.call("git/generate_pr", {
          workspace_id: workspaceId,
          base: params.base,
          ...(params.current_title === undefined ? {} : { current_title: params.current_title }),
          ...(params.current_body === undefined ? {} : { current_body: params.current_body }),
          ...(params.template === undefined ? {} : { template: params.template }),
        });
      } catch (error) {
        set((state) => ({
          error: { ...state.error, [workspaceId]: messageOf(error) },
        }));
        throw error;
      } finally {
        set((state) => ({ generating: { ...state.generating, [workspaceId]: false } }));
      }
    },

    async fixCommitFailure(host, workspaceId) {
      return withBusy(workspaceId, () =>
        host.call("git/fix_commit_failure", { workspace_id: workspaceId }),
      );
    },

    async resolveConflicts(host, workspaceId) {
      return withBusy(workspaceId, () =>
        host.call("git/resolve_conflicts", { workspace_id: workspaceId }),
      );
    },

    async loadCi(host, workspaceId) {
      set((state) => ({ loading: { ...state.loading, [workspaceId]: true } }));
      try {
        const ci = await host.call("git/ci_failures", { workspace_id: workspaceId });
        set((state) => ({
          ci: { ...state.ci, [workspaceId]: ci },
          loading: { ...state.loading, [workspaceId]: false },
        }));
      } catch (error) {
        set((state) => ({
          ci: {
            ...state.ci,
            [workspaceId]: { available: false, error: messageOf(error), runs: [] },
          },
          loading: { ...state.loading, [workspaceId]: false },
        }));
      }
    },

    async loadCiLog(host, workspaceId, runId) {
      const result = await host.call("git/ci_log", {
        workspace_id: workspaceId,
        run_id: runId,
      });
      set((state) => ({ ciLog: { ...state.ciLog, [workspaceId]: result } }));
      return result;
    },

    async createCiFixTask(host, workspaceId, runId) {
      return withBusy(workspaceId, () =>
        host.call("git/ci_fix_task", { workspace_id: workspaceId, run_id: runId }),
      );
    },

    reset(workspaceId) {
      set((state) => {
        const without = <T,>(map: Record<string, T>): Record<string, T> => {
          const next = { ...map };
          delete next[workspaceId];
          return next;
        };
        return {
          status: without(state.status),
          commitResult: without(state.commitResult),
          pushResult: without(state.pushResult),
          continueResult: without(state.continueResult),
          ci: without(state.ci),
          ciLog: without(state.ciLog),
          error: without(state.error),
        };
      });
    },
  };
});
