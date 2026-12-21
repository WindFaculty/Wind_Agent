import type {
  OrchDispatch,
  OrchDispatchState,
  OrchGate,
  OrchTask,
  OrchTaskState,
  OrchWorkerState,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";

export type Tone = "muted" | "accent" | "warn" | "success" | "danger";

export function taskTone(state: OrchTaskState): Tone {
  switch (state) {
    case "pending":
      return "muted";
    case "ready":
      return "accent";
    case "dispatched":
      return "warn";
    case "completed":
      return "success";
    case "failed":
      return "danger";
    case "blocked":
      return "warn";
    default:
      return "muted";
  }
}

export function taskStateLabel(state: OrchTaskState): string {
  return vi.orchestration.taskStates[state] ?? state;
}

export function dispatchTone(state: OrchDispatchState): Tone {
  switch (state) {
    case "pending":
      return "muted";
    case "dispatched":
      return "accent";
    case "completed":
      return "success";
    case "failed":
    case "circuit_broken":
      return "danger";
    default:
      return "muted";
  }
}

export function dispatchStateLabel(state: OrchDispatchState): string {
  return vi.orchestration.dispatchStates[state] ?? state;
}

export function workerTone(state: OrchWorkerState): Tone {
  switch (state) {
    case "starting":
    case "ready":
      return "accent";
    case "stopping":
    case "start_unknown":
    case "stop_unknown":
      return "warn";
    case "succeeded":
      return "success";
    case "failed":
      return "danger";
    case "stopped":
    case "abandoned":
      return "muted";
    default:
      return "muted";
  }
}

export function workerStateLabel(state: OrchWorkerState): string {
  return vi.orchestration.workerStates[state] ?? state;
}

export type RunSummaryState = "running" | "done" | "failed" | "waiting" | "idle";

/** Derived Run summary state from its tasks, dispatches and gates. */
export function runSummaryState(detail: {
  tasks: Record<string, OrchTask>;
  dispatches: Record<string, OrchDispatch>;
  gates: Record<string, OrchGate>;
}): RunSummaryState {
  const tasks = Object.values(detail.tasks);
  const dispatches = Object.values(detail.dispatches);
  const gates = Object.values(detail.gates);
  if (tasks.length === 0) return "idle";
  if (tasks.every((task) => task.state === "completed")) return "done";
  if (
    tasks.some((task) => task.state === "failed") ||
    dispatches.some((dispatch) => dispatch.state === "circuit_broken")
  ) {
    return "failed";
  }
  if (dispatches.some((dispatch) => dispatch.state === "pending" || dispatch.state === "dispatched")) {
    return "running";
  }
  if (tasks.some((task) => task.state === "blocked") || gates.some((gate) => gate.state === "pending")) {
    return "waiting";
  }
  if (tasks.some((task) => task.state === "ready" || task.state === "dispatched")) return "running";
  return "idle";
}

export function runStateLabel(detail: {
  tasks: Record<string, OrchTask>;
  dispatches: Record<string, OrchDispatch>;
  gates: Record<string, OrchGate>;
}): string {
  return vi.orchestration.runState[runSummaryState(detail)];
}

export function runTone(state: RunSummaryState): Tone {
  switch (state) {
    case "running":
      return "accent";
    case "done":
      return "success";
    case "failed":
      return "danger";
    case "waiting":
      return "warn";
    default:
      return "muted";
  }
}

export function sortDispatches(dispatches: OrchDispatch[]): OrchDispatch[] {
  return [...dispatches].sort(
    (left, right) =>
      left.created_ms - right.created_ms ||
      (left.id < right.id ? -1 : left.id > right.id ? 1 : 0),
  );
}
