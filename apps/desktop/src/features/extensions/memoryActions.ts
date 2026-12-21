import type {
  MemoryEntry,
  MemoryScope,
  MemoryUndoResult,
  MemoryUpkeepReport,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { RpcCallError } from "../../ipc/client";
import type { HostClient } from "../../ipc/host";

export function memoryErrorMessage(error: unknown, fallback: string): string {
  if (error instanceof RpcCallError && error.message.trim().length > 0) {
    return error.message;
  }
  return fallback;
}

export function entriesForScope(
  entries: readonly MemoryEntry[],
  scope: MemoryScope,
): MemoryEntry[] {
  return entries.filter((entry) => entry.scope === scope);
}

export async function listMemories(
  host: Pick<HostClient, "call">,
  workspaceId: string,
  markSeen = true,
): Promise<MemoryEntry[]> {
  const result = await host.call("memory/list", {
    workspace_id: workspaceId,
    mark_seen: markSeen,
  });
  return result.entries;
}

export async function saveMemoryEntry(
  host: Pick<HostClient, "call">,
  params: {
    scope: MemoryScope;
    workspaceId?: string;
    memoryId?: string;
    text: string;
  },
): Promise<MemoryEntry> {
  const result = await host.call("memory/update", {
    scope: params.scope,
    ...(params.scope === "workspace" && params.workspaceId
      ? { workspace_id: params.workspaceId }
      : {}),
    ...(params.memoryId === undefined ? {} : { memory_id: params.memoryId }),
    text: params.text,
  });
  return result.entry;
}

export async function deleteMemoryEntry(
  host: Pick<HostClient, "call">,
  params: {
    scope: MemoryScope;
    workspaceId?: string;
    memoryId: string;
  },
): Promise<void> {
  await host.call("memory/delete", {
    scope: params.scope,
    ...(params.scope === "workspace" && params.workspaceId
      ? { workspace_id: params.workspaceId }
      : {}),
    memory_id: params.memoryId,
  });
}

export async function undoMemoryBatch(
  host: Pick<HostClient, "call">,
  params: {
    scope: MemoryScope;
    workspaceId?: string;
    batchId: string;
  },
): Promise<MemoryUndoResult> {
  return host.call("memory/undo", {
    scope: params.scope,
    ...(params.scope === "workspace" && params.workspaceId
      ? { workspace_id: params.workspaceId }
      : {}),
    batch_id: params.batchId,
  });
}

export function formatUndoSummary(result: MemoryUndoResult): string {
  if (result.conflicts.length > 0) {
    return vi.memory.undoConflicts(result.conflicts);
  }
  return result.undone ? vi.memory.undoDone : vi.memory.undoNothing;
}

export async function listMemoryUpkeep(
  host: Pick<HostClient, "call">,
  params: {
    scope: MemoryScope;
    workspaceId?: string;
    limit?: number;
  },
): Promise<MemoryUpkeepReport[]> {
  const result = await host.call("memory/upkeep/list", {
    scope: params.scope,
    ...(params.scope === "workspace" && params.workspaceId
      ? { workspace_id: params.workspaceId }
      : {}),
    ...(params.limit === undefined ? {} : { limit: params.limit }),
  });
  return result.reports;
}
