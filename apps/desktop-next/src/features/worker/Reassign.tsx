import { useState } from "react";
import { chatModels, modelOptions, useCatalog, useModelName } from "@/entities/catalog";
import { HOST_ID, machineName, placeId, useMachineList } from "@/entities/machine";
import { controls, runnerName, useRunners } from "@/entities/orchestration";
import { useClient, type OrchestrationView, type OrchestrationWorker, type VmStatus } from "@/shared/api";
import { useAction } from "@/shared/lib/useAction";
import { Button } from "@/shared/ui/Button";
import { SelectField } from "@/shared/ui/Field";
import { PaneSection } from "@/shared/ui/Pane";
import { changeOf, choicesOf, keysOf } from "./reassign-choices";

const placesOf = (machines: readonly VmStatus[], current: string): [string, string][] => {
  const places: [string, string][] = [
    [HOST_ID, "Máy của bạn"],
    ...machines.map((machine): [string, string] => [machine.vm_id, machineName(machine)]),
  ];
  // A machine that is gone still names where the worker ran.
  return places.some(([key]) => key === current) ? places : [...places, [current, current]];
};

interface Props {
  worker: OrchestrationWorker;
  view: OrchestrationView;
  /** Offer the place alone, where who does the work is not the subject. */
  placeOnly?: boolean;
}

/** Hands the work to a fresh worker somewhere else or with another model. Key it by worker. */
export function Reassign({ worker, view, placeOnly = false }: Props) {
  const client = useClient();
  const machines = useMachineList();
  const catalog = useCatalog();
  const known = useRunners();
  const nameOf = useModelName();
  const { busy, problem, act } = useAction();
  const [picked, setPicked] = useState(() => keysOf(worker));
  if (!controls(worker.state).reassign) return null;
  const { runners, models } = choicesOf(view, known, catalog.status === "ready" ? chatModels(catalog.data) : []);
  const change = changeOf(worker, picked, models);
  const pick = (part: Partial<typeof picked>) => setPicked((old) => ({ ...old, ...part }));

  return (
    <PaneSection>
      <h3>{placeOnly ? "Chuyển chỗ chạy" : "Giao lại việc"}</h3>
      <SelectField
        label="Chạy ở"
        value={picked.place}
        options={placesOf(machines, placeId(worker.place))}
        onChange={(place) => pick({ place })}
      />
      {!placeOnly && (
        <>
          <SelectField
            label="Giao cho"
            value={picked.runner}
            options={runners.map((runner) => [runner, runnerName(runner)])}
            onChange={(runner) => pick({ runner })}
          />
          <SelectField
            label="Model"
            value={picked.model}
            options={modelOptions([...models.values()], undefined, nameOf)}
            onChange={(model) => pick({ model })}
          />
        </>
      )}
      {change && (
        <>
          <p>Lần chạy hiện tại sẽ dừng, worker mới làm lại từ đầu.</p>
          <Button
            tone="primary"
            disabled={busy}
            onClick={() =>
              void act(() => client.orchestration.worker.reassign({ worker_id: worker.worker_id, ...change }))
            }
          >
            Giao lại
          </Button>
        </>
      )}
      {problem && <p role="alert">{problem}</p>}
    </PaneSection>
  );
}
