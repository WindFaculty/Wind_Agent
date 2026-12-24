import { useState } from "react";
import { chatModels, modelOptions, useCatalog, useModelName } from "@/entities/catalog";
import { useMachineList } from "@/entities/machine";
import { controls, OWN_RUNNER, runnerName, useRunners } from "@/entities/orchestration";
import { useClient, type OrchestrationView, type OrchestrationWorker } from "@/shared/api";
import { useAction } from "@/shared/lib/useAction";
import { Button } from "@/shared/ui/Button";
import { SelectField } from "@/shared/ui/Field";
import { PaneSection } from "@/shared/ui/Pane";
import { changeOf, choicesOf, keysOf, placesFor, withRunner } from "./reassign-choices";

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
  if (!controls(worker).reassign) return null;
  const { runners, models } = choicesOf(view, known, catalog.status === "ready" ? chatModels(catalog.data) : []);
  const change = changeOf(worker, picked, models);
  const pick = (part: Partial<typeof picked>) => setPicked((old) => ({ ...old, ...part }));

  return (
    <PaneSection>
      <h3>{placeOnly ? "Chuyển chỗ chạy" : "Giao lại việc"}</h3>
      <SelectField
        label="Chạy ở"
        value={picked.place}
        options={placesFor(picked.runner, machines)}
        onChange={(place) => pick({ place })}
      />
      {picked.runner !== OWN_RUNNER && <p>{runnerName(picked.runner)} chỉ chạy được trên máy của bạn.</p>}
      {!placeOnly && (
        <>
          <SelectField
            label="Giao cho"
            value={picked.runner}
            options={runners.map((runner) => [runner, runnerName(runner)])}
            onChange={(runner) => setPicked((old) => withRunner(old, runner))}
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
          <p>Lần chạy hiện tại sẽ dừng. Worker mới giữ các file đã sửa và bắt đầu lại nhiệm vụ.</p>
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
