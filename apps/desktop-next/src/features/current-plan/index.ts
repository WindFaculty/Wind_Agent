import { useEffect } from "react";
import { create } from "zustand";
import { allJobs, pickJob, planSteps, useRun, useRunList, type Job } from "@/entities/orchestration";
import { useSession } from "@/entities/session";
import type { OrchestrationView } from "@/shared/api";
import { useNavigation } from "@/shared/navigation";

interface Picked {
  runId?: string;
  taskId?: string;
  pickRun(runId: string): void;
  pickTask(taskId: string): void;
}

/** Shared by the pages, so going from a worker to its machine keeps the worker. */
const usePicked = create<Picked>()((set) => ({
  pickRun: (runId) => set({ runId }),
  pickTask: (taskId) => set({ taskId }),
}));

/** The plan the user looks at: the one they picked, else that of the conversation, else the newest. */
export function useCurrentPlan(workspaceId: string) {
  const sessionId = useNavigation((navigation) => navigation.sessionId);
  const session = useSession(sessionId);
  const ofSession = session.status === "ready" ? session.data.session.orchestration_run_id : undefined;
  const { runs, error } = useRunList(workspaceId, ofSession ?? "");
  const { runId: pickedRun, pickRun } = usePicked();
  // A run picked in another project does not count here.
  const picked = runs?.find((run) => run.run_id === pickedRun)?.run_id;
  const runId = picked ?? ofSession ?? runs?.[0]?.run_id;
  return { runs, runsError: error, runId, plan: useRun(runId), pickRun };
}

/**
 * The picked work, by task: running it again makes a new worker. The first
 * choice stays; choosing again after each change would put the controls of
 * another worker under the pointer.
 */
export function useCurrentJob(view: OrchestrationView | undefined): {
  jobs: Job[];
  job: Job | undefined;
  pickTask(taskId: string): void;
} {
  const { taskId, pickTask } = usePicked();
  const jobs = view ? allJobs(planSteps(view)) : [];
  const job = jobs.find(({ task }) => task.task_id === taskId) ?? pickJob(jobs);
  const id = job?.task.task_id;
  useEffect(() => {
    if (id !== undefined && id !== taskId) pickTask(id);
  }, [id, taskId, pickTask]);
  return { jobs, job, pickTask };
}
