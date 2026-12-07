import { create } from "zustand";
import type {
  ChangeSetSummary,
  ChangesetGetResult,
  ChangesetReviewParams,
  ChangesetReviewResult,
  ReviewConflict,
} from "../generated/protocol";
import type { HostClient } from "../ipc/host";

/**
 * Unreviewed ChangeSets per workspace plus the last fetched details. The
 * protocol's `changeset/list` filter field is `status`; the M1 brief calls it
 * "review_state", so the host is expected to accept "unreviewed" here.
 */
export interface ReviewStoreState {
  summaries: Record<string, ChangeSetSummary[]>;
  details: Record<string, ChangesetGetResult>;
  conflicts: Record<string, ReviewConflict[]>;
  loading: Record<string, boolean>;
  loadingDetails: Record<string, boolean>;
  error: Record<string, string | undefined>;
  refresh(host: HostClient, workspaceId: string): Promise<void>;
  get(host: HostClient, changesetId: string): Promise<ChangesetGetResult | null>;
  review(
    host: HostClient,
    workspaceId: string,
    params: ChangesetReviewParams,
  ): Promise<ChangesetReviewResult>;
}

export const useReviewStore = create<ReviewStoreState>()((set, get) => ({
  summaries: {},
  details: {},
  conflicts: {},
  loading: {},
  loadingDetails: {},
  error: {},

  async refresh(host, workspaceId) {
    set((state) => ({
      loading: { ...state.loading, [workspaceId]: true },
      error: { ...state.error, [workspaceId]: undefined },
    }));
    try {
      const result = await host.call("changeset/list", {
        workspace_id: workspaceId,
        status: "unreviewed",
      });
      set((state) => ({
        summaries: { ...state.summaries, [workspaceId]: result.changesets },
        loading: { ...state.loading, [workspaceId]: false },
      }));
    } catch (error) {
      set((state) => ({
        loading: { ...state.loading, [workspaceId]: false },
        error: {
          ...state.error,
          [workspaceId]: error instanceof Error ? error.message : String(error),
        },
      }));
    }
  },

  async get(host, changesetId) {
    set((state) => ({
      loadingDetails: { ...state.loadingDetails, [changesetId]: true },
    }));
    try {
      const result = await host.call("changeset/get", { changeset_id: changesetId });
      set((state) => ({
        details: { ...state.details, [changesetId]: result },
        loadingDetails: { ...state.loadingDetails, [changesetId]: false },
      }));
      return result;
    } catch (error) {
      set((state) => ({
        loadingDetails: { ...state.loadingDetails, [changesetId]: false },
        error: {
          ...state.error,
          [changesetId]: error instanceof Error ? error.message : String(error),
        },
      }));
      return null;
    }
  },

  async review(host, workspaceId, params) {
    const result = await host.call("changeset/review", params);
    const key = params.changeset_id ?? params.turn_id ?? workspaceId;
    set((state) => ({
      conflicts: { ...state.conflicts, [key]: result.conflicts },
    }));
    await get().refresh(host, workspaceId);
    if (params.changeset_id) await get().get(host, params.changeset_id);
    return result;
  },
}));
