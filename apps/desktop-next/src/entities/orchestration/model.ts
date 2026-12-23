import type {
  OrchestrationTask,
  OrchestrationView,
  OrchestrationWorker,
  OrchestrationWorkerState,
} from "@/shared/api";
import type { Tone } from "@/shared/ui/State";

/** One piece of work: a task and the worker that has it now. */
export interface Job {
  task: OrchestrationTask;
  /** The newest attempt; earlier ones were stopped, failed or handed over. */
  worker?: OrchestrationWorker;
  attempts: number;
}

/** A step of the plan with the work it is made of. */
export interface PlanStep {
  task: OrchestrationTask;
  jobs: Job[];
  /** Numbers, from 1, of the steps that must finish first and have not. */
  waitsFor: number[];
}

const jobOf = (task: OrchestrationTask): Job => {
  const worker = task.workers.at(-1);
  return { task, attempts: task.workers.length, ...(worker && { worker }) };
};

export function planSteps({ tasks }: OrchestrationView): PlanStep[] {
  const top = tasks.filter((task) => task.parent_id === undefined);
  return top.map((task) => {
    const parts = tasks.filter((other) => other.parent_id === task.task_id);
    // A step without parts, or with a worker of its own, is work itself.
    const own = parts.length === 0 || task.workers.length > 0 ? [task] : [];
    return {
      task,
      jobs: [...own, ...parts].map(jobOf),
      waitsFor: top.flatMap((other, index) =>
        task.deps.includes(other.task_id) && other.state !== "completed" ? [index + 1] : [],
      ),
    };
  });
}

export const allJobs = (steps: readonly PlanStep[]): Job[] => steps.flatMap((step) => step.jobs);

/** Work the user most likely wants to see first. */
export const pickJob = (jobs: readonly Job[]): Job | undefined =>
  (["waiting_user", "running", "starting"] as const)
    .map((state) => jobs.find((job) => job.worker?.state === state))
    .find(Boolean) ?? jobs[0];

type StateInfo = readonly [name: string, tone: Tone];
const STATES: Record<OrchestrationWorkerState, StateInfo> = {
  queued: ["Chờ", "idle"],
  starting: ["Đang mở", "run"],
  running: ["Đang làm", "run"],
  waiting_user: ["Cần bạn", "need"],
  paused: ["Tạm dừng", "idle"],
  stopping: ["Đang dừng", "stop"],
  stopped: ["Đã dừng", "stop"],
  succeeded: ["Xong", "done"],
  failed: ["Có lỗi", "stop"],
  abandoned: ["Đã bỏ", "stop"],
  uncertain: ["Không rõ kết quả", "need"],
};

export const workerState = (worker: OrchestrationWorker | undefined): StateInfo =>
  worker ? (STATES[worker.state] ?? [worker.state, "idle"]) : STATES.queued;

const OPEN: readonly OrchestrationWorkerState[] = ["queued", "starting", "running", "waiting_user", "paused"];
const ENDED_BADLY: readonly OrchestrationWorkerState[] = ["failed", "stopped", "abandoned"];

/** What the host accepts for a worker in this state. */
export function controls(state: OrchestrationWorkerState) {
  const open = OPEN.includes(state);
  const ended = ENDED_BADLY.includes(state);
  return {
    pause: state === "running" || state === "starting",
    resume: state === "paused",
    stop: open,
    /** `retry` follows an attempt that ended; an open one is handed over to a fresh worker. */
    rerun: ended ? ("retry" as const) : open ? ("reassign" as const) : undefined,
    reassign: open || ended,
    abandon: state === "uncertain",
  };
}

const RUNNERS: Record<string, string> = { internal: "Wind Agent", codex: "Codex", claude_code: "Claude Code" };
export const runnerName = (runner: string): string => RUNNERS[runner] ?? runner.replace(/^acp:/, "");

export const tokensOf = ({ usage }: OrchestrationWorker): number => usage.input_tokens + usage.output_tokens;
