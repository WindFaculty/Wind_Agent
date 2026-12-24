import { Laptop, MonitorPlay, Plus } from "lucide-react";
import { useState } from "react";
import { HOST_ID, machineName, placeId, useMachines } from "@/entities/machine";
import { workerState, type Job } from "@/entities/orchestration";
import { useClient, useSupports, type HostMachine, type VmState, type VmStatus } from "@/shared/api";
import { formatGb, formatGib } from "@/shared/lib/format";
import { useAction } from "@/shared/lib/useAction";
import { Button, IconButton } from "@/shared/ui/Button";
import { Empty, Pane, PaneHead } from "@/shared/ui/Pane";
import { Popover } from "@/shared/ui/Popover";
import { State } from "@/shared/ui/State";
import { Switch } from "@/shared/ui/Switch";
import { CreateMachine } from "./CreateMachine";
import css from "./MachineList.module.css";

const STATES: Record<VmState, string> = {
  not_created: "Chưa tạo",
  creating: "Đang tạo",
  running: "Đang chạy",
  attaching: "Đang kết nối lại",
  stopped: "Đang tắt",
  error: "Có lỗi",
};

/** Leaves out what the machine has not reported. */
function describe({ state, cpus, memory_mib, ram_bytes }: VmStatus): string {
  const used = state === "running" && ram_bytes !== undefined ? `dùng ${formatGb(ram_bytes)}` : undefined;
  const size = memory_mib === undefined ? undefined : formatGib(memory_mib);
  const memory = used && size ? `${used} trên ${size} RAM` : (used ?? size) && `${used ?? size} RAM`;
  return [STATES[state], cpus !== undefined && `${cpus} nhân`, memory].filter(Boolean).join(", ");
}

const hostLine = (host: HostMachine): string => `${host.os}, ${host.cpus} nhân, ${formatGib(host.memory_mib)} RAM`;

/** Turning a machine off ends the work inside it, so ask when there is any. */
function Power({ machine, busyJobs }: { machine: VmStatus; busyJobs: number }) {
  const { vm } = useClient();
  const { busy, problem, act } = useAction();
  const [asking, setAsking] = useState(false);
  const { vm_id, state } = machine;
  const on = state === "running" || state === "attaching";
  const stop = () => {
    setAsking(false);
    void act(() => vm.stop({ vm_id }));
  };
  return (
    <>
      <Switch
        label={`${on ? "Tắt" : "Bật"} ${machineName(machine)}`}
        on={on}
        disabled={busy || state === "creating"}
        onChange={(next) => (next ? void act(() => vm.start({ vm_id })) : busyJobs > 0 ? setAsking(true) : stop())}
      />
      {asking && on && (
        <div className={css.ask}>
          <p>{busyJobs} worker đang làm trong máy này. Tắt máy sẽ cắt ngang việc đó.</p>
          <Button tone="danger" onClick={stop}>
            Tắt máy
          </Button>
          <Button onClick={() => setAsking(false)}>Giữ máy chạy</Button>
        </div>
      )}
      {(problem ?? machine.message) && (
        <p className={css.ask} role={problem ? "alert" : undefined}>
          {problem ?? machine.message}
        </p>
      )}
    </>
  );
}

const BUSY = new Set(["starting", "running", "waiting_user", "pausing", "stopping"]);

export function MachineList({ jobs, machineId, taskId, onMachine, onJob }: {
  /** Work of the plan on screen. */
  jobs: Job[];
  machineId: string;
  /** Picked work; undefined while the whole machine is shown. */
  taskId: string | undefined;
  onMachine(id: string): void;
  onJob(job: Job): void;
}) {
  const state = useMachines();
  const canCreate = useSupports("vm.create");
  if (state.status !== "ready")
    return (
      <Pane side aria-label="Nơi chạy">
        <PaneHead title="Nơi chạy" />
        <Empty>
          {state.status === "loading" ? (
            "Đang tìm máy."
          ) : (
            <>
              <p role="alert">Không đọc được danh sách máy: {state.error.message}</p>
              <Button onClick={state.retry}>Thử lại</Button>
            </>
          )}
        </Empty>
      </Pane>
    );

  const { machines, host } = state.data;
  const places = [
    ...machines
      .toSorted((a, b) => machineName(a).localeCompare(machineName(b), "vi", { numeric: true }))
      .map((machine) => ({ id: machine.vm_id, name: machineName(machine), line: describe(machine), machine })),
    { id: HOST_ID, name: "Máy của bạn", line: hostLine(host), machine: undefined },
  ];
  return (
    <Pane side aria-label="Nơi chạy">
      <PaneHead title="Nơi chạy">
        {canCreate && (
          <Popover
            align="start"
            trigger={(props) => (
              <IconButton label="Tạo máy ảo" {...props}>
                <Plus />
              </IconButton>
            )}
          >
            {(close) => <CreateMachine onDone={close} />}
          </Popover>
        )}
      </PaneHead>
      <ul className={css.list}>
        {places.map(({ id, name, line, machine }) => {
          const inside = jobs.filter(({ worker }) => worker && placeId(worker.place) === id);
          const Icon = machine ? MonitorPlay : Laptop;
          return (
            <li key={id} className={css.place}>
              <div className={css.head}>
                <button
                  type="button"
                  aria-current={(taskId === undefined && id === machineId) || undefined}
                  onClick={() => onMachine(id)}
                >
                  <b>
                    <Icon size={17} /> {name}
                  </b>
                  <span>{line}</span>
                </button>
                {machine && (
                  <Power
                    machine={machine}
                    busyJobs={inside.filter(({ worker }) => worker && BUSY.has(worker.state)).length}
                  />
                )}
              </div>
              {inside.map((job) => {
                const [stateName, tone] = workerState(job.worker);
                return (
                  <button
                    key={job.task.task_id}
                    type="button"
                    className={css.job}
                    aria-current={job.task.task_id === taskId || undefined}
                    onClick={() => onJob(job)}
                  >
                    <b>{job.worker?.title}</b>
                    <span>{job.worker?.activity}</span>
                    <State tone={tone}>{stateName}</State>
                  </button>
                );
              })}
            </li>
          );
        })}
      </ul>
    </Pane>
  );
}
