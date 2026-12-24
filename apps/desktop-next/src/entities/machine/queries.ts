import {
  defineLive,
  updateLive,
  useLive,
  type Client,
  type VmActivity,
  type VmDisplayStatus,
  type VmMetricSample,
} from "@/shared/api";
import { applyActivityEvent, applyDisplayEvent, applyMachinesEvent, applyMetricsEvent, type Machines } from "./model";

export const machinesLive = defineLive<null, Machines, "vms">({
  key: () => "",
  topic: () => "vms",
  load: async (client) => {
    const { items, host, watermark } = await client.vm.list({ limit: 100 });
    return { data: { machines: items.map((item) => item.vm), host }, watermark };
  },
  apply: applyMachinesEvent,
});

/** Oldest first. */
export const activityLive = defineLive<string, VmActivity[], `vm:${string}`>({
  key: (vmId) => vmId,
  topic: (vmId) => `vm:${vmId}`,
  load: async (client, vm_id) => {
    const { items, watermark } = await client.vm.activity.list({ vm_id, limit: 200 });
    return { data: items.toReversed(), watermark };
  },
  apply: applyActivityEvent,
});

export const metricsLive = defineLive<string, VmMetricSample[], `vm:${string}`>({
  key: (vmId) => vmId,
  topic: (vmId) => `vm:${vmId}`,
  load: async (client, vm_id) => {
    const { samples, watermark } = await client.vm.metrics.get({ vm_id });
    return { data: samples, watermark };
  },
  apply: applyMetricsEvent,
});

export const displayLive = defineLive<string, VmDisplayStatus | undefined, `vm:${string}`>({
  key: (vmId) => vmId,
  topic: (vmId) => `vm:${vmId}`,
  load: async (client, vm_id) => {
    const [{ watermark }, data] = await Promise.all([
      client.vm.status({ vm_id }),
      client.supports("vm.display.status")
        ? client.vm.display.status({ vm_id }).catch(() => undefined)
        : Promise.resolve(undefined),
    ]);
    return { data, watermark };
  },
  apply: applyDisplayEvent,
});

export const useMachines = () => useLive(machinesLive, null);
export const useActivity = (vmId: string) => useLive(activityLive, vmId);
export const useMetrics = (vmId: string | undefined) => useLive(metricsLive, vmId);

export function useDisplayStatus(vmId: string | undefined): VmDisplayStatus | undefined {
  const state = useLive(displayLive, vmId);
  return state.status === "ready" ? state.data : undefined;
}

export function noteDisplayStatus(client: Client, vmId: string, status: VmDisplayStatus): void {
  updateLive(client, displayLive, vmId, () => status);
}

const NONE: never[] = [];
/** Machines for names and choices; empty until they are known. */
export function useMachineList() {
  const state = useMachines();
  return state.status === "ready" ? state.data.machines : NONE;
}
