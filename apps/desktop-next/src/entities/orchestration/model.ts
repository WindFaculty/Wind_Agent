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

const OPEN: readonly OrchestrationWorkerState[] = [
  "queued",
  "starting",
  "running",
  "waiting_user",
  "pausing",
  "paused",
];

export type StepState = "waiting" | "asked" | "running" | "failed" | "done";

/** A step of the plan with the work it is made of. */
export interface PlanStep {
  task: OrchestrationTask;
  jobs: Job[];
  /** Read off the work: the host keeps no state of its own for a step made of parts. */
  state: StepState;
  started_ms?: number;
  /** Something the user must choose before this step can go on. */
  gated: boolean;
  /** Numbers, from 1, of the steps that must finish first and have not. */
  waitsFor: number[];
}

const jobOf = (task: OrchestrationTask): Job => {
  const worker = task.workers.at(-1);
  return { task, attempts: task.workers.length, ...(worker && { worker }) };
};

function stepState({ state }: OrchestrationTask, jobs: readonly Job[]): StepState {
  if (state === "completed" || jobs.every((job) => job.task.state === "completed")) return "done";
  const workers = jobs.flatMap((job) => job.worker ?? []);
  if (workers.some((worker) => worker.state === "waiting_user")) return "asked";
  if (workers.some((worker) => OPEN.includes(worker.state) || worker.state === "stopping")) return "running";
  if (state === "failed" || workers.some((worker) => worker.state === "failed")) return "failed";
  return "waiting";
}

export function planSteps({ tasks, gates }: OrchestrationView): PlanStep[] {
  const top = tasks.filter((task) => task.parent_id === undefined);
  return top.map((task) => {
    const parts = tasks.filter((other) => other.parent_id === task.task_id);
    // A step without parts, or with a worker of its own, is work itself.
    const own = parts.length === 0 || task.workers.length > 0 ? [task] : [];
    const jobs = [...own, ...parts].map(jobOf);
    const starts = [task, ...parts].flatMap((part) => part.started_ms ?? []);
    return {
      task,
      jobs,
      state: stepState(task, jobs),
      ...(starts.length > 0 && { started_ms: Math.min(...starts) }),
      gated: gates.some((gate) => gate.state === "pending" && gate.task_id === task.task_id),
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
  pausing: ["Sắp tạm dừng", "need"],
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

const ENDED_BADLY: readonly OrchestrationWorkerState[] = ["failed", "stopped", "abandoned"];

/** Wind Agent's own runner. Only it can be paused, and only it works in a machine. */
export const OWN_RUNNER = "internal";

/** What the host accepts for this worker in its present state. */
export function controls({ state, runner }: Pick<OrchestrationWorker, "state" | "runner">) {
  const open = OPEN.includes(state);
  const ended = ENDED_BADLY.includes(state);
  return {
    pause: runner === OWN_RUNNER && (state === "running" || state === "starting"),
    /** While it finishes its step, this takes the pause back. */
    resume: state === "pausing" || state === "paused",
    stop: open,
    /** `retry` follows an attempt that ended; an open one is handed over to a fresh worker. */
    rerun: ended ? ("retry" as const) : open ? ("reassign" as const) : undefined,
    reassign: open || ended,
    abandon: state === "uncertain",
  };
}

const RUNNERS: Record<string, string> = { [OWN_RUNNER]: "Wind Agent", codex: "Codex", claude_code: "Claude Code" };
export const runnerName = (runner: string): string => RUNNERS[runner] ?? runner.replace(/^acp:/, "");

export const tokensOf = ({ usage }: OrchestrationWorker): number => usage.input_tokens + usage.output_tokens;
