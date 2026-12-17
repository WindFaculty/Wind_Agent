import { useEffect, useState } from "react";
import type { VmResourcesResult } from "../../generated/protocol";
import { activeHost } from "../../state/runtime";

export type VmResourcesView = VmResourcesResult;

export interface VmResourcesHook {
  resources: VmResourcesView | undefined;
  error: string | undefined;
  reload: () => void;
}

const POLL_MS = 5000;

/** Poll `vm/resources` mỗi 5 giây khi bảng máy ảo đang mở. */
export function useVmResources(sessionId: string | null): VmResourcesHook {
  const [resources, setResources] = useState<VmResourcesView | undefined>(undefined);
  const [error, setError] = useState<string | undefined>(undefined);
  const [reloadTick, setReloadTick] = useState(0);

  useEffect(() => {
    let cancelled = false;
    setResources(undefined);
    setError(undefined);
    if (!sessionId) return;
    let timer: number | undefined;
    const poll = async () => {
      try {
        const host = activeHost();
        const next = (await host.call("vm/resources", {
          session_id: sessionId,
        })) as unknown as VmResourcesView;
        if (cancelled || next.session_id !== sessionId) return;
        setResources(next);
        setError(undefined);
      } catch (e) {
        if (cancelled) return;
        setError(e instanceof Error ? e.message : String(e));
      } finally {
        if (!cancelled) {
          timer = window.setTimeout(() => void poll(), POLL_MS);
        }
      }
    };
    void poll();
    return () => {
      cancelled = true;
      if (timer !== undefined) window.clearTimeout(timer);
    };
  }, [sessionId, reloadTick]);

  return {
    resources,
    error,
    reload: () => setReloadTick((value) => value + 1),
  };
}
