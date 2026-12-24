import { useMemo, useState } from "react";
import { HOST_ID, screenOwners, SHARED_ID, useActivity, useMachineList } from "@/entities/machine";
import { useSupports, type OrchestrationWorker, type VmActivity } from "@/shared/api";
import { Button } from "@/shared/ui/Button";
import { Empty, Pane, PaneHead } from "@/shared/ui/Pane";
import { SelectField } from "@/shared/ui/Field";
import { Segmented } from "@/shared/ui/Segmented";
import { ActivityLog } from "./ActivityLog";
import css from "./MachineActivity.module.css";
import { Screen, type ScreenMode } from "./Screen";
import { useReplay } from "./useReplay";

const MODES = [
  ["live", "Trực tiếp"],
  ["replay", "Xem lại"],
] as const;

function initialScreenMode(running: boolean | undefined): ScreenMode | undefined {
  if (running === undefined) return undefined;
  return running ? "live" : "replay";
}

const isBy = (worker: OrchestrationWorker) => (entry: VmActivity) =>
  worker.session_id === undefined ? entry.worker === worker.title : entry.session_id === worker.session_id;

/**
 * Whose screen to show in the shared machine: the worker on view, else whoever
 * acted last when the machine was opened. It stays there until the user picks
 * another, so two agents at work do not make the picture jump back and forth.
 */
function useScreenOwner(list: VmActivity[] | undefined, shared: boolean, workerSession: string | undefined) {
  const [picked, pickOwner] = useState<string>();
  const owners = useMemo(() => (shared && list ? screenOwners(list) : []), [shared, list]);
  const latest = owners[0]?.sessionId;
  if (picked === undefined && latest !== undefined) pickOwner(latest);
  if (!shared) return { sessionId: undefined, others: [], pickOwner };
  if (workerSession !== undefined) return { sessionId: workerSession, others: [], pickOwner };
  const others = owners.map(({ sessionId, name }): [string, string] => [sessionId, name]);
  return { sessionId: picked ?? latest, others, pickOwner };
}

/**
 * What was done in a machine, by one worker or by everyone. Key it by machine
 * and worker: the position in the replay belongs to them.
 */
export function MachineActivity({
  machineId,
  title,
  worker,
  runningWorker,
}: {
  machineId: string;
  title: string;
  worker: OrchestrationWorker | undefined;
  /** Whether a worker is running in this machine; `undefined` while plan data is loading. */
  runningWorker: boolean | undefined;
}) {
  const state = useActivity(machineId);
  const all = state.status === "ready" ? state.data : undefined;
  const list = useMemo(() => (worker ? all?.filter(isBy(worker)) : all) ?? [], [all, worker]);
  const replay = useReplay(list);

  const supportsDisplay = useSupports("vm.display.open");
  const machines = useMachineList();
  const machineRunning = machines.some((machine) => machine.vm_id === machineId && machine.state === "running");
  const { sessionId, others, pickOwner } = useScreenOwner(all, machineId === SHARED_ID, worker?.session_id);
  const hasScreen = machineId === SHARED_ID ? sessionId !== undefined : machineId !== HOST_ID;
  const canLive = hasScreen && supportsDisplay && machineRunning;

  const [picked, setPicked] = useState<ScreenMode>();
  const [defaultMode, setDefaultMode] = useState<ScreenMode | undefined>(() => initialScreenMode(runningWorker));
  if (defaultMode === undefined && runningWorker !== undefined) {
    setDefaultMode(initialScreenMode(runningWorker));
  }
  const mode: ScreenMode = canLive ? (picked ?? defaultMode ?? "replay") : "replay";
  const switchToReplay = () => {
    if (canLive) setPicked("replay");
  };

  return (
    <Pane aria-label="Hoạt động">
      <PaneHead title={title}>
        {canLive && all !== undefined && (
          <Segmented label="Chế độ màn hình" value={mode} options={MODES} onChange={setPicked} />
        )}
      </PaneHead>
      {all ? (
        <>
          {mode === "live" && others.length > 1 && sessionId !== undefined && (
            <div className={css.owner}>
              <SelectField label="Màn hình của" value={sessionId} options={others} onChange={pickOwner} />
            </div>
          )}
          {/* Workers on the user's computer run commands only: there is no screen of their own. */}
          {machineId !== HOST_ID && (
            <Screen
              machineId={machineId}
              sessionId={sessionId}
              list={list}
              replay={replay}
              mode={mode}
              onReplay={switchToReplay}
            />
          )}
          <ActivityLog
            vmId={machineId}
            list={list}
            index={replay.index}
            showWorker={worker === undefined}
            onPick={(at) => {
              switchToReplay();
              replay.seek(at);
            }}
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
