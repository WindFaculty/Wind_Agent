import { ChevronDown } from "lucide-react";
import { useState } from "react";
import { useCurrentJob, useCurrentPlan } from "@/features/current-plan";
import { useSetting } from "@/entities/setting";
import { PlanBoard } from "@/features/plan-board";
import { WorkerDetail } from "@/features/worker";
import type { OrchestrationRun } from "@/shared/api";
import { formatWhen } from "@/shared/lib/format";
import { useMedia } from "@/shared/lib/useMedia";
import { useNavigation } from "@/shared/navigation";
import { Button } from "@/shared/ui/Button";
import { Columns } from "@/shared/ui/Columns";
import { Empty, Pane } from "@/shared/ui/Pane";
import { Popover, PopoverItem } from "@/shared/ui/Popover";
import { Segmented } from "@/shared/ui/Segmented";
import css from "./ManagePage.module.css";

type Part = "plan" | "worker";
const PARTS = [
  ["plan", "Kế hoạch"],
  ["worker", "Worker"],
] as const;

function RunPicker({ runs, current, onPick }: {
  runs: OrchestrationRun[];
  current: string;
  onPick(runId: string): void;
}) {
  return (
    <Popover
      align="end"
      trigger={(props) => (
        <Button {...props}>
          Kế hoạch khác <ChevronDown size={16} />
        </Button>
      )}
    >
      {(close) =>
        runs.map((run) => (
          <PopoverItem
            key={run.run_id}
            current={run.run_id === current}
            onClick={() => {
              onPick(run.run_id);
              close();
            }}
          >
            {run.objective} <small>{formatWhen(run.created_ms)}</small>
          </PopoverItem>
        ))
      }
    </Popover>
  );
}

function NoPlan() {
  const go = useNavigation((navigation) => navigation.go);
  const { setting, problem, save } = useSetting();
  if (setting && !setting.orchestration.enabled)
    return (
      <>
        <p>Agent chính đang tự làm mọi việc. Cho agent chia việc lớn cho worker thì các bước và worker sẽ hiện ở đây.</p>
        <Button
          tone="primary"
          onClick={() => void save((old) => ({ orchestration: { ...old.orchestration, enabled: true } }))}
        >
          Cho agent chia việc
        </Button>
        {problem && <p role="alert">Chưa lưu được: {problem}</p>}
      </>
    );
  return (
    <>
      <p>Chưa có kế hoạch nào. Giao một việc lớn cho agent chính trong hội thoại mới, các bước và worker sẽ hiện ở đây.</p>
      <Button tone="primary" onClick={() => go("agent")}>
        Mở trang Agent
      </Button>
    </>
  );
}

/** The plan with its workers, and beside it the worker the user picked. */
export function ManagePage({ workspaceId }: { workspaceId: string }) {
  const narrow = useMedia("(max-width: 1000px)");
  const { runs, runsError, runId, plan: state, pickRun } = useCurrentPlan(workspaceId);
  const { job, pickTask } = useCurrentJob(state.status === "ready" ? state.data : undefined);
  const [part, setPart] = useState<Part>("plan");

  if (runId === undefined || state.status !== "ready") {
    const problem = runId === undefined ? runsError : state.status === "error" ? state.error : undefined;
    return (
      <Pane aria-label="Quản lý">
        <Empty>
          {problem ? (
            <>
              <p role="alert">Không đọc được kế hoạch: {problem.message}</p>
              {state.status === "error" && <Button onClick={state.retry}>Thử lại</Button>}
            </>
          ) : runId === undefined && runs ? (
            <NoPlan />
          ) : (
            <p>Đang mở kế hoạch.</p>
          )}
        </Empty>
      </Pane>
    );
  }

  const view = state.data;
  const board = (
    <PlanBoard
      view={view}
      selected={job?.task.task_id}
      onSelect={(taskId) => {
        pickTask(taskId);
        setPart("worker");
      }}
      picker={
        runs && runs.length > 1 && <RunPicker runs={runs} current={runId} onPick={pickRun} />
      }
    />
  );
  // One panel per task, so a message about one worker never shows on another.
  const detail = job && <WorkerDetail key={job.task.task_id} job={job} view={view} />;

  if (narrow)
    return (
      <div className={css.narrow}>
        <Segmented label="Phần đang xem" value={part} options={PARTS} onChange={setPart} />
        {part === "worker" && detail ? detail : board}
      </div>
    );
  return (
    <Columns
      id="manage"
      columns={[
        { id: "plan", min: 480, content: board },
        ...(detail ? [{ id: "worker", size: 390, min: 300, content: detail }] : []),
      ]}
    />
  );
}
