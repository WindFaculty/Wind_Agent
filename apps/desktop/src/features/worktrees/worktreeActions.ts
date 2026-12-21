import type {
  WorktreeCleanupApplyResult,
  WorktreeCleanupPreviewParams,
  WorktreeCleanupPreviewResult,
  WorktreeListResult,
  WorktreeState,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { RpcCallError } from "../../ipc/client";
import type { HostClient } from "../../ipc/host";

/** Registry states a cleanup rule may target (active states are never allowed). */
export const CLEANUP_STATES = ["leftover", "discarded", "ready"] as const;
export type CleanupState = (typeof CLEANUP_STATES)[number];

export interface CleanupRulesDraft {
  olderThanDays: string;
  states: CleanupState[];
  includeDirty: boolean;
}

export function defaultCleanupRules(): CleanupRulesDraft {
  return { olderThanDays: "7", states: ["leftover", "discarded"], includeDirty: false };
}

export function parseOlderThanDays(value: string): number | undefined {
  const trimmed = value.trim();
  if (!/^\d+$/.test(trimmed)) return undefined;
  const days = Number(trimmed);
  return Number.isSafeInteger(days) && days >= 0 ? days : undefined;
}

export function buildPreviewParams(
  draft: CleanupRulesDraft,
): { params?: WorktreeCleanupPreviewParams; error?: string } {
  const days = parseOlderThanDays(draft.olderThanDays);
  if (days === undefined) return { error: vi.worktrees.rules.invalidDays };
  if (draft.states.length === 0) return { error: vi.worktrees.rules.noStates };
  return {
    params: {
      older_than_days: days,
      states: draft.states as WorktreeState[],
      include_dirty: draft.includeDirty,
    },
  };
}

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "—";
  if (bytes < 1024) return `${bytes} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let value = bytes / 1024;
  let index = 0;
  while (value >= 1024 && index < units.length - 1) {
    value /= 1024;
    index += 1;
  }
  return `${value.toLocaleString("vi-VN", { maximumFractionDigits: 1 })} ${units[index]}`;
}

export function formatAge(ageMs: number): string {
  const minutes = Math.max(0, Math.floor(ageMs / 60_000));
  if (minutes < 60) return vi.worktrees.ageMinutes(minutes);
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return vi.worktrees.ageHours(hours);
  return vi.worktrees.ageDays(Math.floor(hours / 24));
}

export async function listWorktrees(
  host: HostClient,
  workspaceId?: string,
): Promise<WorktreeListResult> {
  return host.call("worktree/list", workspaceId ? { workspace_id: workspaceId } : {});
}

export async function previewCleanup(
  host: HostClient,
  params: WorktreeCleanupPreviewParams,
): Promise<WorktreeCleanupPreviewResult> {
  return host.call("worktree/cleanup_preview", params);
}

export async function applyCleanup(
  host: HostClient,
  previewToken: string,
  worktreeIds: string[],
): Promise<WorktreeCleanupApplyResult> {
  return host.call("worktree/cleanup_apply", {
    preview_token: previewToken,
    worktree_ids: worktreeIds,
  });
}

export function worktreeError(error: unknown): string {
  const code = error instanceof RpcCallError ? error.data?.code : undefined;
  switch (code) {
    case "lifecycle_conflict":
      return vi.worktrees.errors.lifecycle_conflict;
    case "invalid_params":
      return vi.worktrees.errors.invalid_params;
    case "not_found":
      return vi.worktrees.errors.not_found;
    default:
      return vi.worktrees.errors.actionFailed;
  }
}
