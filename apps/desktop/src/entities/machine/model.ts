import type { HostMachine, VmActivity, VmEvent, VmMetricSample, VmsEvent, VmStatus, WorkerPlace } from "@/shared/api";

/** Id of the user's own computer where the API asks for a machine. */
export const HOST_ID = "host";
/** The machine that sessions share. Each session in it has a screen of its own. */
export const SHARED_ID = "default";

export interface Machines {
  machines: VmStatus[];
  host: HostMachine;
}

export function applyMachinesEvent(data: Machines, event: VmsEvent): Machines {
  const { machines } = data;
  if (event.type === "vm.deleted")
    return { ...data, machines: machines.filter((machine) => machine.vm_id !== event.data.vm_id) };
  if (event.type !== "vm.updated") return data;
  const at = machines.findIndex((machine) => machine.vm_id === event.data.vm_id);
  return { ...data, machines: at < 0 ? [...machines, event.data] : machines.with(at, event.data) };
}

/** Adds new activity at the end and settles a command when it ends. */
export function applyActivityEvent(list: VmActivity[], event: VmEvent): VmActivity[] {
  if (event.type === "vm.activity_added") {
    const at = list.findIndex((entry) => entry.activity_id === event.data.activity_id);
    return at < 0 ? [...list, event.data] : list.with(at, event.data);
  }
  if (event.type !== "exec.updated" || event.data.state !== "exited") return list;
  const { exec_id, exit_code } = event.data;
  const at = list.findLastIndex((entry) => entry.exec_id === exec_id);
  const entry = list[at];
  return entry ? list.with(at, { ...entry, ok: exit_code === 0 }) : list;
}

const KEPT_SAMPLES = 90;
export const applyMetricsEvent = (samples: VmMetricSample[], event: VmEvent): VmMetricSample[] =>
  event.type === "vm.measured" ? [...samples, event.data].slice(-KEPT_SAMPLES) : samples;

export const machineName = (machine: VmStatus): string => machine.name ?? machine.vm_id;
export const placeId = (place: WorkerPlace): string => (place.type === "vm" ? place.vm_id : HOST_ID);

export function placeName(id: string, machines: readonly VmStatus[]): string {
  if (id === HOST_ID) return "Máy của bạn";
  const machine = machines.find((entry) => entry.vm_id === id);
  return machine ? machineName(machine) : id;
}

export interface ScreenOwner {
  sessionId: string;
  name: string;
}

/** Who has worked in the shared machine, the most recent first. */
export function screenOwners(list: readonly VmActivity[]): ScreenOwner[] {
  const names = new Map<string, string>();
  for (const { session_id, worker } of list.toReversed()) {
    if (!names.has(session_id)) names.set(session_id, worker ?? "Phiên chưa đặt tên");
  }
  return [...names].map(([sessionId, name]) => ({ sessionId, name }));
}

export const isCommand = (entry: VmActivity): boolean => entry.kind === "command";
export const isRunning = (entry: VmActivity): boolean => entry.exec_id !== undefined && entry.ok === undefined;

/**
 * Where to read what a command printed. The shared machine keeps it with the
 * session that ran the command, under the tool call; there is none to read for
 * a command on the user's computer.
 */
export function outputOf(machineId: string, entry: VmActivity): { vmId: string; execId: string } | undefined {
  if (!isCommand(entry)) return undefined;
  if (entry.exec_id !== undefined) return { vmId: machineId, execId: entry.exec_id };
  if (machineId !== SHARED_ID || entry.tool_call_id === undefined) return undefined;
  return { vmId: entry.session_id, execId: entry.tool_call_id };
}
