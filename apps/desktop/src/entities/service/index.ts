import { defineLive, useLive, type ServiceStatus } from "@/shared/api";
import { applySystemEvent, troubled } from "./model";

export { serviceWords } from "./model";

const servicesLive = defineLive<null, ServiceStatus[], "system">({
  key: () => "",
  topic: () => "system",
  load: async (client) => {
    const { status, watermark } = await client.system.status();
    return { data: status.services, watermark };
  },
  apply: applySystemEvent,
});

/** Background services that stopped by themselves; the host is bringing them back. */
export function useTroubledServices(): ServiceStatus[] {
  const state = useLive(servicesLive, null);
  return state.status === "ready" ? troubled(state.data) : [];
}
