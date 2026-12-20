import { useEffect, useState } from "react";
import type { AgentVmStatusResult, AgentVmTemplateResult } from "../../generated/protocol";
import { activeHost } from "../../state/runtime";

/** Chu kỳ poll trạng thái máy ảo dùng chung. */
export const AGENT_VM_POLL_MS = 2000;

export interface AgentVmHook {
  status: AgentVmStatusResult | undefined;
  template: AgentVmTemplateResult | undefined;
  error: string | undefined;
  busy: boolean;
  start: () => Promise<void>;
  stop: () => Promise<void>;
  setResources: (processors: number, memoryMib: number) => Promise<void>;
  resizeDisk: (diskGib: number) => Promise<void>;
  buildTemplate: () => Promise<void>;
  reload: () => void;
}

/** Poll `agent_vm/status` khi bảng hiển thị và cung cấp thao tác điều khiển. */
export function useAgentVmStatus(): AgentVmHook {
  const [status, setStatus] = useState<AgentVmStatusResult | undefined>(undefined);
  const [template, setTemplate] = useState<AgentVmTemplateResult | undefined>(undefined);
  const [error, setError] = useState<string | undefined>(undefined);
  const [busy, setBusy] = useState(false);
  const [tick, setTick] = useState(0);

  useEffect(() => {
    let alive = true;
    let timer: number | undefined;
    const load = async () => {
      try {
        const next = await activeHost().call("agent_vm/status", {});
        if (!alive) return;
        setStatus(next);
        setError(undefined);
      } catch (e) {
        if (!alive) return;
        setError(e instanceof Error ? e.message : String(e));
      } finally {
        if (alive) timer = window.setTimeout(() => void load(), AGENT_VM_POLL_MS);
      }
    };
    void load();
    return () => {
      alive = false;
      if (timer !== undefined) window.clearTimeout(timer);
    };
  }, [tick]);

  const refresh = async () => {
    try {
      const next = await activeHost().call("agent_vm/status", {});
      setStatus(next);
      setError(undefined);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  };

  const runStatus = async (
    action: () => Promise<AgentVmStatusResult>,
  ): Promise<void> => {
    setBusy(true);
    setError(undefined);
    try {
      const next = await action();
      setStatus(next);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  return {
    status,
    template,
    error,
    busy,
    start: () => runStatus(() => activeHost().call("agent_vm/start", {})),
    stop: () => runStatus(() => activeHost().call("agent_vm/stop", { force: false })),
    setResources: (processors, memoryMib) =>
      runStatus(() =>
        activeHost().call("agent_vm/set_resources", {
          processors,
          memory_mib: memoryMib,
        }),
      ),
    resizeDisk: (diskGib) =>
      runStatus(() => activeHost().call("agent_vm/resize_disk", { disk_gib: diskGib })),
    buildTemplate: async () => {
      setBusy(true);
      setError(undefined);
      try {
        const next = await activeHost().call("agent_vm/build_template", {});
        setTemplate(next);
        await refresh();
      } catch (e) {
        setError(e instanceof Error ? e.message : String(e));
      } finally {
        setBusy(false);
      }
    },
    reload: () => setTick((value) => value + 1),
  };
}
