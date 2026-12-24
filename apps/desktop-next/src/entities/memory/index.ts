import { useCallback, useEffect, useState } from "react";
import { useClient, type MemoryEntry, type MemoryUpkeepReport } from "@/shared/api";

export interface Memory {
  entries: MemoryEntry[];
  /** Latest first. */
  reports: MemoryUpkeepReport[];
}

/** Notes of the user and of a project. The host sends no event for them, so call `reload` after a change. */
export function useMemory(workspaceId: string) {
  const client = useClient();
  const [memory, setMemory] = useState<Memory>();
  const [problem, setProblem] = useState<string>();
  const reload = useCallback(async () => {
    try {
      const [{ items: entries }, own, project] = await Promise.all([
        client.memory.list({ workspace_id: workspaceId, mark_seen: true }),
        client.memory.upkeep.list({ scope: "user", limit: 5 }),
        client.memory.upkeep.list({ scope: "workspace", workspace_id: workspaceId, limit: 5 }),
      ]);
      const reports = [...own.items, ...project.items].toSorted((a, b) => b.created_ms - a.created_ms);
      setMemory({ entries, reports });
      setProblem(undefined);
    } catch (error) {
      setProblem(error instanceof Error ? error.message : String(error));
    }
  }, [client, workspaceId]);
  useEffect(() => void reload(), [reload]);
  return { memory, problem, reload };
}
