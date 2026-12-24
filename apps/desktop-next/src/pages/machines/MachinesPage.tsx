import { useState } from "react";
import { useModelName } from "@/entities/catalog";
import { HOST_ID, placeId, placeName, useMachineList } from "@/entities/machine";
import { runnerName, tokensOf, workerState, type Job } from "@/entities/orchestration";
import { useCurrentJob, useCurrentPlan } from "@/features/current-plan";
import { MachineActivity } from "@/features/machine-activity";
import { MachineList } from "@/features/machine-list";
import { MachineUsage } from "@/features/machine-usage";
import { Reassign, WorkerControls } from "@/features/worker";
import type { OrchestrationView, OrchestrationWorker } from "@/shared/api";
import { useNow } from "@/shared/lib/clock";
import { formatCount, formatSpan, formatTime, formatUsd } from "@/shared/lib/format";
import { useMedia } from "@/shared/lib/useMedia";
import { useNavigation } from "@/shared/navigation";
import { Button } from "@/shared/ui/Button";
import { Columns } from "@/shared/ui/Columns";
import { Facts } from "@/shared/ui/Facts";
import { Pane, PaneHead, PaneSection } from "@/shared/ui/Pane";
import { Segmented } from "@/shared/ui/Segmented";
import { State } from "@/shared/ui/State";
import css from "./MachinesPage.module.css";

type Part = "places" | "activity" | "facts";
const PARTS = [
  ["places", "Nơi chạy"],
  ["activity", "Màn hình"],
  ["facts", "Thông số"],
] as const;

function WorkerFacts({ worker, view }: { worker: OrchestrationWorker; view: OrchestrationView }) {
  const now = useNow();
  const nameOf = useModelName();
  const go = useNavigation((navigation) => navigation.go);
  const { started_ms: from, finished_ms: to } = worker;
  return (
    <>
      <PaneSection>
        <WorkerControls worker={worker} />
        <Facts
          facts={[
            from !== undefined && ["Bắt đầu", formatTime(from)],
            from !== undefined && ["Thời gian chạy", formatSpan((to ?? now) - from)],
            ["Trình chạy", runnerName(worker.runner)],
            ["Model", nameOf(worker.model_ref)],
            ["Lần gọi model", formatCount(worker.calls)],
            ["Token", formatCount(tokensOf(worker))],
            ["Chi phí", formatUsd(worker.cost_usd)],
            ["File đã sửa", formatCount(worker.files.length)],
          ]}
        />
        <Button onClick={() => go("manage")}>Xem nhiệm vụ ở trang Quản lý</Button>
      </PaneSection>
      <Reassign key={worker.worker_id} placeOnly worker={worker} view={view} />
    </>
  );
}

/** Where work runs: the machines, what happens on one of them, and its numbers. */
export function MachinesPage({ workspaceId }: { workspaceId: string }) {
  const narrow = useMedia("(max-width: 1000px)");
  const { runs, runsError, runId, plan } = useCurrentPlan(workspaceId);
  const view = plan.status === "ready" ? plan.data : undefined;
  const { jobs, job, pickTask } = useCurrentJob(view);
  const machines = useMachineList();
  // Set while the user looks at a whole machine instead of one worker.
  const [machine, setMachine] = useState<string>();
  const [part, setPart] = useState<Part>("activity");

  const worker = machine === undefined ? job?.worker : undefined;
  const machineId = machine ?? (worker ? placeId(worker.place) : (machines[0]?.vm_id ?? HOST_ID));
  const name = placeName(machineId, machines);
  const [stateName, tone] = workerState(worker);
  const planSettled =
    (runs !== undefined || runsError !== undefined) && (runId === undefined || plan.status !== "loading");
  const runningWorker = planSettled
    ? jobs.some(
        ({ worker: entry }) =>
          entry !== undefined &&
          placeId(entry.place) === machineId &&
          (entry.state === "starting" || entry.state === "running"),
      )
    : undefined;

  const places = (
    <MachineList
      jobs={jobs}
      machineId={machineId}
      taskId={worker?.task_id}
      onMachine={(id) => {
        setMachine(id);
        setPart("activity");
      }}
      onJob={({ task }: Job) => {
        setMachine(undefined);
        pickTask(task.task_id);
        setPart("activity");
      }}
    />
  );
  const activity = (
    <MachineActivity
      key={`${machineId}/${worker?.worker_id ?? ""}`}
      machineId={machineId}
      title={worker?.title ?? name}
      worker={worker}
      runningWorker={runningWorker}
    />
  );
  const facts = (
    <Pane side aria-label="Thông số">
      <PaneHead title="Thông số">{worker && <State tone={tone}>{stateName}</State>}</PaneHead>
      <div className={css.scroll}>
        {worker && view && <WorkerFacts worker={worker} view={view} />}
        <MachineUsage machineId={machineId} name={name} />
      </div>
    </Pane>
  );

  if (narrow)
    return (
      <div className={css.narrow}>
        <Segmented label="Phần đang xem" value={part} options={PARTS} onChange={setPart} />
        {part === "places" ? places : part === "activity" ? activity : facts}
      </div>
    );
  return (
    <Columns
      id="machines"
      columns={[
        { id: "places", size: 258, min: 220, content: places },
        { id: "activity", min: 380, content: activity },
        { id: "facts", size: 300, min: 260, content: facts },
      ]}
    />
  );
}
