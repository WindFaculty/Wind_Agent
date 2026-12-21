import { create } from "zustand";
import type {
  ChangeSetSummary,
  ChangesetGetResult,
  ChangesetReviewParams,
  ChangesetReviewResult,
  ReviewConflict,
  ReviewNote,
  ReviewNoteAddParams,
  ReviewNoteDeleteParams,
  ReviewNoteResolveParams,
  ReviewNoteUpdateParams,
} from "../generated/protocol";
import type { HostClient } from "../ipc/host";

/** Unreviewed ChangeSets per workspace plus the last fetched details. */
export interface ReviewStoreState {
  summaries: Record<string, ChangeSetSummary[]>;
  details: Record<string, ChangesetGetResult>;
  conflicts: Record<string, ReviewConflict[]>;
  notes: Record<string, ReviewNote[]>;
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
  loadNotes(host: HostClient, changesetId: string): Promise<void>;
  addNote(host: HostClient, params: ReviewNoteAddParams): Promise<ReviewNote>;
  updateNote(host: HostClient, changesetId: string, params: ReviewNoteUpdateParams): Promise<ReviewNote>;
  resolveNote(
    host: HostClient,
    changesetId: string,
    params: ReviewNoteResolveParams,
  ): Promise<ReviewNote>;
  deleteNote(host: HostClient, changesetId: string, params: ReviewNoteDeleteParams): Promise<void>;
}

// React compares consecutive Zustand snapshots by reference. During startup
// and failed loads the workspace has no entry yet, so reuse one empty array.
const EMPTY_SUMMARIES: ChangeSetSummary[] = [];
export const EMPTY_NOTES: ReviewNote[] = [];

export function selectReviewSummaries(state: ReviewStoreState, workspaceId: string) {
  return state.summaries[workspaceId] ?? EMPTY_SUMMARIES;
}

export const useReviewStore = create<ReviewStoreState>()((set, get) => ({
  summaries: {},
  details: {},
  conflicts: {},
  notes: {},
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
        review_state: "unreviewed",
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
      error: { ...state.error, [changesetId]: undefined },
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
    set((state) => {
      const current = state.summaries[workspaceId] ?? [];
      const merged = new Map(current.map((summary) => [summary.changeset_id, summary]));
      for (const summary of result.changesets) {
        if (summary.review_state === "unreviewed") merged.set(summary.changeset_id, summary);
        else merged.delete(summary.changeset_id);
      }
      return {
        summaries: { ...state.summaries, [workspaceId]: [...merged.values()] },
        conflicts: { ...state.conflicts, [key]: result.conflicts },
      };
    });
    if (params.changeset_id) await get().get(host, params.changeset_id);
    return result;
  },

  async loadNotes(host, changesetId) {
    try {
      const result = await host.call("review/note.list", { changeset_id: changesetId });
      set((state) => ({ notes: { ...state.notes, [changesetId]: result.notes } }));
    } catch {
      set((state) => ({ notes: { ...state.notes, [changesetId]: EMPTY_NOTES } }));
    }
  },

  async addNote(host, params) {
    const result = await host.call("review/note.add", params);
    await get().loadNotes(host, params.changeset_id);
    return result.note;
  },

  async updateNote(host, changesetId, params) {
    const result = await host.call("review/note.update", params);
    await get().loadNotes(host, changesetId);
    return result.note;
  },

  async resolveNote(host, changesetId, params) {
    const result = await host.call("review/note.resolve", params);
    await get().loadNotes(host, changesetId);
    return result.note;
  },

  async deleteNote(host, changesetId, params) {
    await host.call("review/note.delete", params);
    await get().loadNotes(host, changesetId);
  },
}));

export function reviewChangeSet(host: HostClient, workspaceId: string, changesetId: string, action: "keep" | "revert") {
  return useReviewStore.getState().review(host, workspaceId, {
    changeset_id: changesetId, scope: "all", targets: [], action,
  });
}
