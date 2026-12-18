import { useEffect, useRef, useState } from "react";
import { activeHost } from "../../state/runtime";

export type VmState =
  | "creating"
  | "running"
  | "stopped"
  | "attaching"
  | "error"
  | "not_created";

export type VmNetworkPreset = "default" | "proxy_only" | "offline";

export type VmFeatureName =
  | "guestd"
  | "concurrent_exec"
  | "memory_grow"
  | "memory_shrink"
  | "cpu_hotplug"
  | "display"
  | "gui_tools"
  | "vsock"
  | "root";

export interface VmFeatureView {
  name: VmFeatureName;
  supported: boolean;
  active: boolean;
  limitation?: string;
}

/** Một thao tác bất đồng bộ của bảng máy ảo. */
export type VmAction = () => Promise<void>;

export interface VmStatusView {
  session_id: string;
  state: VmState;
  pid?: number;
  /** Phần trăm CPU nhân 100 (1234 = 12,34%). */
  cpu_percent_x100?: number;
  ram_bytes?: number;
  scratch_used_bytes?: number;
  work_used_bytes?: number;
  preset: VmNetworkPreset;
  root: boolean;
  message?: string;
  conflicts?: string[];
  features?: VmFeatureView[];
}

export interface VmStatusHook {
  status: VmStatusView | undefined;
  error: string | undefined;
  cpuHistory: number[];
  ramHistory: number[];
  reload: () => void;
}

const HISTORY_LIMIT = 60;
const POLL_MS = 1500;

/** Poll `vm/status` khi panel hiển thị; giữ lịch sử CPU/RAM cho sparkline. */
export function useVmStatus(sessionId: string | null): VmStatusHook {
  const [status, setStatus] = useState<VmStatusView | undefined>(undefined);
  const [error, setError] = useState<string | undefined>(undefined);
  const [cpuHistory, setCpuHistory] = useState<number[]>([]);
  const [ramHistory, setRamHistory] = useState<number[]>([]);
  const [reloadTick, setReloadTick] = useState(0);
  const alive = useRef(true);

  useEffect(() => {
    alive.current = true;
    setStatus(undefined);
    setError(undefined);
    setCpuHistory([]);
    setRamHistory([]);
    if (!sessionId) return;
    let timer: number | undefined;
    const poll = async () => {
      try {
        const host = activeHost();
        const next = (await host.call("vm/status", {
          session_id: sessionId,
        })) as unknown as VmStatusView;
        if (!alive.current) return;
        setStatus(next);
        setError(undefined);
        if (typeof next.cpu_percent_x100 === "number") {
          setCpuHistory((prev) =>
            [...prev.slice(-(HISTORY_LIMIT - 1)), next.cpu_percent_x100! / 100],
          );
        }
        if (typeof next.ram_bytes === "number") {
          setRamHistory((prev) =>
            [...prev.slice(-(HISTORY_LIMIT - 1)), next.ram_bytes!],
          );
        }
      } catch (e) {
        if (!alive.current) return;
        setError(e instanceof Error ? e.message : String(e));
      } finally {
        if (alive.current) {
          timer = window.setTimeout(() => void poll(), POLL_MS);
        }
      }
    };
    void poll();
    return () => {
      alive.current = false;
      if (timer !== undefined) window.clearTimeout(timer);
    };
  }, [sessionId, reloadTick]);

  return {
    status,
    error,
    cpuHistory,
    ramHistory,
    reload: () => setReloadTick((v) => v + 1),
  };
}

/** Định dạng byte cho UI (khớp các nơi khác trong app). */
export function formatBytes(bytes: number | undefined): string {
  if (bytes === undefined) return "—";
  if (bytes < 1024) return `${bytes} B`;
  const units = ["KiB", "MiB", "GiB", "TiB"];
  let value = bytes / 1024;
  let unit = units[0];
  for (const next of units.slice(1)) {
    if (value < 1024) break;
    value /= 1024;
    unit = next;
  }
  return `${value >= 100 ? value.toFixed(0) : value.toFixed(1)} ${unit}`;
}
