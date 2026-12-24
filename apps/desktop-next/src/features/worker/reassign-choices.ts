import { HOST_ID, placeId, placeName, SHARED_ID } from "@/entities/machine";
import { OWN_RUNNER } from "@/entities/orchestration";
import type {
  ModelRef,
  OrchestrationRunner,
  OrchestrationView,
  OrchestrationWorker,
  OrchestrationWorkerReassignParams,
  VmStatus,
} from "@/shared/api";
import { AUTO, modelKey } from "@/shared/lib/model";

export interface Picked {
  /** `HOST_ID` or the id of a machine. */
  place: string;
  runner: string;
  model: string;
}

export const keysOf = ({ place, runner, model_ref }: OrchestrationWorker): Picked => ({
  place: placeId(place),
  runner,
  model: modelKey(model_ref),
});

/** What the user can pick, plus what this plan already uses. */
export function choicesOf(
  view: OrchestrationView,
  runners: readonly OrchestrationRunner[],
  enabled: readonly ModelRef[],
): { runners: string[]; models: Map<string, ModelRef> } {
  const workers = view.tasks.flatMap((task) => task.workers);
  return {
    runners: [
      ...new Set([
        ...runners.filter(({ available }) => available).map(({ runner }) => runner),
        ...workers.map((worker) => worker.runner),
      ]),
    ],
    models: new Map([AUTO, ...workers.map((worker) => worker.model_ref), ...enabled].map(({ provider_id, model_id }) => {
        const ref = { provider_id, model_id };
        return [modelKey(ref), ref] as const;
      })),
  };
}

/** Where this runner can work: other programs are installed on the user's computer only. */
export function placesFor(runner: string, machines: readonly VmStatus[]): [string, string][] {
  const shared = runner === OWN_RUNNER && machines.some(({ vm_id }) => vm_id === SHARED_ID);
  return (shared ? [HOST_ID, SHARED_ID] : [HOST_ID]).map((id) => [id, placeName(id, machines)]);
}

/** Picks a runner, and leaves the machine when that runner cannot work in one. */
export const withRunner = (picked: Picked, runner: string): Picked => ({
  ...picked,
  runner,
  place: runner === OWN_RUNNER ? picked.place : HOST_ID,
});

/** Only what differs from the worker now; undefined when nothing does. */
export function changeOf(
  worker: OrchestrationWorker,
  picked: Picked,
  models: ReadonlyMap<string, ModelRef>,
): Omit<OrchestrationWorkerReassignParams, "worker_id"> | undefined {
  const now = keysOf(worker);
  const model = picked.model === now.model ? undefined : models.get(picked.model);
  const change = {
    ...(picked.place !== now.place && {
      place: picked.place === HOST_ID ? { type: "host" as const } : { type: "vm" as const, vm_id: picked.place },
    }),
    ...(picked.runner !== now.runner && { runner: picked.runner }),
    ...(model && { model_ref: model }),
  };
  return Object.keys(change).length > 0 ? change : undefined;
}
