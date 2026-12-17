import { useEffect, useState } from "react";
import type { VmSessionSummary } from "../../generated/protocol";
import { activeHost, historyLoader } from "../../state/runtime";
import { useSessionStore } from "../../state/sessionStore";

const POLL_MS = 3000;

export interface VmAgentsHook {
  sessions: VmSessionSummary[] | undefined;
  error: boolean;
  reload: () => void;
}

/**
 * Poll `vm/list` khi khung "Máy ảo" hiển thị. Phiên chưa có bản ghi ở
 * frontend được nạp lịch sử một lần để biết agent đang làm gì; sự kiện
 * trực tiếp của mọi phiên đã chảy vào sessionStore qua `session/update`.
 */
export function useVmAgents(workspaceId: string): VmAgentsHook {
  const [sessions, setSessions] = useState<VmSessionSummary[] | undefined>(undefined);
  const [error, setError] = useState(false);
  const [tick, setTick] = useState(0);

  useEffect(() => {
    let alive = true;
    let timer: number | undefined;
    const poll = async () => {
      try {
        const host = activeHost();
        const result = await host.call("vm/list", { workspace_id: workspaceId });
        if (!alive) return;
        setSessions(result.sessions);
        setError(false);
        const store = useSessionStore.getState();
        for (const entry of result.sessions) {
          const record = store.sessions[entry.session_id];
          if (!record?.loaded && !record?.loading && !record?.loadError) {
            void store.loadHistory(entry.session_id, historyLoader(host, entry.session_id), true);
          }
        }
      } catch {
        if (alive) setError(true);
      } finally {
        if (alive) timer = window.setTimeout(() => void poll(), POLL_MS);
      }
    };
    void poll();
    return () => {
      alive = false;
      if (timer !== undefined) window.clearTimeout(timer);
    };
  }, [workspaceId, tick]);

  return { sessions, error, reload: () => setTick((value) => value + 1) };
}
