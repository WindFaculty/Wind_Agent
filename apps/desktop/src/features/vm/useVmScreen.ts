import { useEffect, useRef, useState } from "react";
import type { VmConsoleResult, VmExecInfo, VmProcess } from "../../generated/protocol";
import { activeHost, historyLoader } from "../../state/runtime";
import { useSessionStore } from "../../state/sessionStore";

export const EXEC_POLL_MS = 1000;
export const PROCESS_POLL_MS = 3000;

export interface VmExecPoll {
  execs: VmExecInfo[] | undefined;
  error: string | undefined;
}

/** Poll `vm/exec_list` mỗi giây khi tab hiển thị; nạp lịch sử phiên chạy lệnh nếu chưa có. */
export function useVmExecs(sessionId: string): VmExecPoll {
  const [execs, setExecs] = useState<VmExecInfo[] | undefined>(undefined);
  const [error, setError] = useState<string | undefined>(undefined);

  useEffect(() => {
    let alive = true;
    let timer: number | undefined;
    setExecs(undefined);
    setError(undefined);
    const poll = async () => {
      try {
        const host = activeHost();
        const result = await host.call("vm/exec_list", { session_id: sessionId });
        if (!alive) return;
        setExecs(result.execs);
        setError(undefined);
        const store = useSessionStore.getState();
        for (const exec of result.execs) {
          const record = store.sessions[exec.session_id];
          if (!record?.loaded && !record?.loading && !record?.loadError) {
            void store.loadHistory(exec.session_id, historyLoader(host, exec.session_id));
          }
        }
      } catch (e) {
        if (!alive) return;
        setError(e instanceof Error ? e.message : String(e));
      } finally {
        if (alive) timer = window.setTimeout(() => void poll(), EXEC_POLL_MS);
      }
    };
    void poll();
    return () => {
      alive = false;
      if (timer !== undefined) window.clearTimeout(timer);
    };
  }, [sessionId]);

  return { execs, error };
}

export interface VmProcessPoll {
  processes: VmProcess[] | undefined;
  error: string | undefined;
  /** Lần poll gần nhất gặp VM đang chạy lệnh: `processes` là ảnh chụp cũ (nếu có). */
  busy: boolean;
}

/** Poll `vm/processes` mỗi 3 giây khi tab hiển thị. */
export function useVmProcesses(sessionId: string): VmProcessPoll {
  const [processes, setProcesses] = useState<VmProcess[] | undefined>(undefined);
  const [error, setError] = useState<string | undefined>(undefined);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let alive = true;
    let timer: number | undefined;
    setProcesses(undefined);
    setError(undefined);
    setBusy(false);
    const poll = async () => {
      try {
        const result = await activeHost().call("vm/processes", { session_id: sessionId });
        if (!alive) return;
        // VM đang chạy lệnh: host không probe (guest chỉ chạy một lệnh một lúc),
        // giữ ảnh chụp cũ thay vì xóa bảng.
        setBusy(result.busy === true);
        if (result.busy !== true) setProcesses(result.processes);
        setError(undefined);
      } catch (e) {
        if (!alive) return;
        setError(e instanceof Error ? e.message : String(e));
      } finally {
        if (alive) timer = window.setTimeout(() => void poll(), PROCESS_POLL_MS);
      }
    };
    void poll();
    return () => {
      alive = false;
      if (timer !== undefined) window.clearTimeout(timer);
    };
  }, [sessionId]);

  return { processes, error, busy };
}

export interface VmConsoleState {
  open: boolean;
  setOpen: (open: boolean) => void;
  result: VmConsoleResult | undefined;
  loading: boolean;
  error: string | undefined;
  refresh: () => void;
}

/** Tải `vm/console` khi mở `<details>` console; đóng mặc định. */
export function useVmConsole(sessionId: string): VmConsoleState {
  const [open, setOpen] = useState(false);
  const [result, setResult] = useState<VmConsoleResult | undefined>(undefined);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | undefined>(undefined);
  const [tick, setTick] = useState(0);
  const previousSession = useRef(sessionId);

  useEffect(() => {
    if (previousSession.current === sessionId) return;
    previousSession.current = sessionId;
    setOpen(false);
    setResult(undefined);
    setError(undefined);
  }, [sessionId]);

  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    setLoading(true);
    setError(undefined);
    void (async () => {
      try {
        const next = await activeHost().call("vm/console", { session_id: sessionId });
        if (cancelled) return;
        setResult(next);
      } catch (e) {
        if (cancelled) return;
        setError(e instanceof Error ? e.message : String(e));
      } finally {
        if (!cancelled) setLoading(false);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [sessionId, open, tick]);

  return {
    open,
    setOpen,
    result,
    loading,
    error,
    refresh: () => setTick((value) => value + 1),
  };
}
