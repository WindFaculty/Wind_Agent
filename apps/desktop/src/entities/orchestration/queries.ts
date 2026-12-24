import { useEffect, useState } from "react";
import {
  ApiError,
  applyOrchestrationEvent,
  defineLive,
  orchestrationView,
  useClient,
  useLive,
  type OrchestrationRun,
  type OrchestrationRunner,
  type Watermark,
  type WorkerLogEntry,
} from "@/shared/api";

export const runLive = defineLive({
  key: (runId: string) => runId,
  topic: (runId: string) => `orchestration:${runId}` as const,
  load: async (client, run_id) => {
    const result = await client.orchestration.run.get({ run_id });
    return { data: orchestrationView(result), watermark: result.watermark };
  },
  apply: applyOrchestrationEvent,
});

export interface WorkerLog {
  entries: WorkerLogEntry[];
  /** Entries before the first one shown exist. */
  cut: boolean;
}

export const logLive = defineLive({
  key: ({ runId, workerId }: { runId: string; workerId: string }) => `${runId}/${workerId}`,
  topic: ({ runId }) => `orchestration:${runId}` as const,
  load: async (client, { workerId }): Promise<{ data: WorkerLog; watermark: Watermark }> => {
    const { items, next_cursor, watermark } = await client.orchestration.worker.log.list({
      worker_id: workerId,
      limit: 100,
    });
    return { data: { entries: items, cut: next_cursor !== undefined }, watermark };
  },
  apply: (log, event, { workerId }) =>
    event.type === "worker.logged" && event.data.worker_id === workerId
      ? { ...log, entries: [...log.entries, event.data.entry] }
      : log,
});

export const useRun = (runId: string | undefined) => useLive(runLive, runId);

export const useWorkerLog = (runId: string, workerId: string | undefined) =>
  useLive(logLive, workerId === undefined ? undefined : { runId, workerId });

/** Plans of a workspace, newest first. Read again when `version` changes: the list has no topic. */
export function useRunList(workspaceId: string, version: string) {
  const client = useClient();
  const [state, setState] = useState<{ runs?: OrchestrationRun[]; error?: ApiError }>({});
  useEffect(() => {
    let current = true;
    client.orchestration.run.list({ workspace_id: workspaceId, limit: 50 }).then(
      ({ items }) => current && setState({ runs: items }),
      (error: unknown) => {
        if (current && error instanceof ApiError) setState((old) => ({ ...old, error }));
      },
    );
    return () => {
      current = false;
    };
  }, [client, workspaceId, version]);
  return state;
}

const NO_RUNNERS: OrchestrationRunner[] = [];
/** Agents that can take a task. Empty until known: the choice then keeps to those the plan uses. */
export function useRunners(): OrchestrationRunner[] {
  const client = useClient();
  const [runners, setRunners] = useState(NO_RUNNERS);
  useEffect(() => {
    let current = true;
    client.orchestration.runner.list().then(
      ({ items }) => current && setRunners(items),
      () => {},
    );
    return () => {
      current = false;
    };
  }, [client]);
  return runners;
}
