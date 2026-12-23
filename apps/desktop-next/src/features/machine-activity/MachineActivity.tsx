import { useMemo } from "react";
import { HOST_ID, useActivity } from "@/entities/machine";
import type { OrchestrationWorker, VmActivity } from "@/shared/api";
import { Button } from "@/shared/ui/Button";
import { Empty, Pane, PaneHead } from "@/shared/ui/Pane";
import { ActivityLog } from "./ActivityLog";
import css from "./MachineActivity.module.css";
import { Screen } from "./Screen";
import { useReplay } from "./useReplay";

const isBy = (worker: OrchestrationWorker) => (entry: VmActivity) =>
  worker.session_id === undefined ? entry.worker === worker.title : entry.session_id === worker.session_id;

/**
 * What was done in a machine, by one worker or by everyone. Key it by machine
 * and worker: the position in the replay belongs to them.
 */
export function MachineActivity({ machineId, title, worker }: {
  machineId: string;
  title: string;
  worker: OrchestrationWorker | undefined;
}) {
  const state = useActivity(machineId);
  const all = state.status === "ready" ? state.data : undefined;
  const list = useMemo(() => (worker ? all?.filter(isBy(worker)) : all) ?? [], [all, worker]);
  const replay = useReplay(list);
  return (
    <Pane aria-label="Hoạt động">
      <PaneHead title={title} />
      {all ? (
        <>
          {/* Workers on the user's computer run commands only: there is no screen of their own. */}
          {machineId !== HOST_ID && <Screen list={list} replay={replay} />}
          <ActivityLog
            vmId={machineId}
            list={list}
            index={replay.index}
            showWorker={worker === undefined}
            onPick={replay.seek}
          />
        </>
      ) : (
        <Empty>
          {state.status === "error" ? (
            <>
              <p role="alert">Không đọc được nhật ký: {state.error.message}</p>
              <Button onClick={state.retry}>Thử lại</Button>
            </>
          ) : (
            <p className={css.none}>Đang đọc nhật ký.</p>
          )}
        </Empty>
      )}
    </Pane>
  );
}
