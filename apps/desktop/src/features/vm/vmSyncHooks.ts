import { useEffect, useState } from "react";
import type { VmFileChange, VmSyncEntry } from "../../generated/protocol";
import { activeHost } from "../../state/runtime";
import { sortVmChanges } from "./vmSync";

const POLL_MS = 3000;

export interface VmSyncChangesHook {
  files: VmFileChange[] | undefined;
  error: boolean;
  reload: () => void;
}

export interface VmSyncLogHook {
  entries: VmSyncEntry[] | undefined;
  error: boolean;
  reload: () => void;
}

/** Poll `vm/changes` mỗi 3 giây khi tab hiển thị; không chồng request. */
export function useVmSyncChanges(sessionId: string): VmSyncChangesHook {
  const [files, setFiles] = useState<VmFileChange[] | undefined>(undefined);
  const [error, setError] = useState(false);
  const [tick, setTick] = useState(0);

  useEffect(() => {
    let alive = true;
    let timer: number | undefined;
    setFiles(undefined);
    setError(false);
    const poll = async () => {
      try {
        const host = activeHost();
        const result = await host.call("vm/changes", { session_id: sessionId });
        if (!alive) return;
        setFiles(sortVmChanges(result.files));
        setError(false);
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
  }, [sessionId, tick]);

  return { files, error, reload: () => setTick((value) => value + 1) };
}

/** Poll `vm/sync_log` mỗi 3 giây khi tab hiển thị; không chồng request. */
export function useVmSyncLog(sessionId: string): VmSyncLogHook {
  const [entries, setEntries] = useState<VmSyncEntry[] | undefined>(undefined);
  const [error, setError] = useState(false);
  const [tick, setTick] = useState(0);

  useEffect(() => {
    let alive = true;
    let timer: number | undefined;
    setEntries(undefined);
    setError(false);
    const poll = async () => {
      try {
        const host = activeHost();
        const result = await host.call("vm/sync_log", { session_id: sessionId, limit: 100 });
        if (!alive) return;
        setEntries(result.entries);
        setError(false);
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
  }, [sessionId, tick]);

  return { entries, error, reload: () => setTick((value) => value + 1) };
}
