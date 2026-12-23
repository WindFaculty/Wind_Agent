import type { TopicEvent } from "./events";
import type { OrchestrationEvent, OrchestrationRunGetResult } from "./generated/types";

/** What the management screen shows of one run. Logs and messages are read separately. */
export type OrchestrationView = Omit<OrchestrationRunGetResult, "watermark">;

export function orchestrationView(snapshot: OrchestrationRunGetResult): OrchestrationView {
  const { run, tasks, gates, plan_path } = snapshot;
  return { run, tasks, gates, ...(plan_path !== undefined && { plan_path }) };
}

/** Replaces the entry with the same key, or appends it. */
function upsert<T>(list: T[], entry: T, key: (entry: T) => string): T[] {
  const copy = list.slice();
  const at = copy.findIndex((other) => key(other) === key(entry));
  copy[at < 0 ? copy.length : at] = entry;
  return copy;
}

/**
 * Applies one event of `orchestration:<run_id>` without changing the input. A
 * snapshot plus the events after its watermark equals a later snapshot.
 */
export function applyOrchestrationEvent(
  view: OrchestrationView,
  event: OrchestrationEvent | TopicEvent<`orchestration:${string}`>,
): OrchestrationView {
  switch (event.type) {
    case "run.updated":
      return { ...view, run: event.data };
    case "task.updated":
      return { ...view, tasks: upsert(view.tasks, event.data, (task) => task.task_id) };
    case "worker.updated":
      return {
        ...view,
        tasks: view.tasks.map((task) =>
          task.task_id === event.data.task_id
            ? {
                ...task,
                workers: upsert(task.workers, event.data, (worker) => worker.worker_id),
              }
            : task,
        ),
      };
    case "gate.updated":
      return { ...view, gates: upsert(view.gates, event.data, (gate) => gate.gate_id) };
    default:
      // Logs and messages are not in the snapshot; newer types are not known.
      return view;
  }
}
