import { useState } from "react";
import { activeHost } from "../../state/runtime";

export type VmOrphanKind = "process" | "session_dir" | "temp_dir";

export interface VmOrphanView {
  kind: VmOrphanKind;
  session_id?: string;
  pid?: number;
  path?: string;
  bytes?: number;
  reason: string;
  cleaned: boolean;
}

export interface VmOrphansView {
  orphans: VmOrphanView[];
  freed_bytes: number;
}

export interface VmOrphansHook {
  result?: VmOrphansView;
  error?: string;
  busy: boolean;
  scan: () => Promise<void>;
  apply: () => Promise<void>;
}

/** Gọi `vm/orphans` (dry-run khi quét, apply khi người dùng xác nhận dọn). */
export function useVmOrphans(): VmOrphansHook {
  const [result, setResult] = useState<VmOrphansView | undefined>(undefined);
  const [error, setError] = useState<string | undefined>(undefined);
  const [busy, setBusy] = useState(false);

  async function call(apply: boolean) {
    setBusy(true);
    setError(undefined);
    try {
      const next = (await activeHost().call("vm/orphans", {
        apply,
      })) as unknown as VmOrphansView;
      setResult(next);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  }

  return {
    result,
    error,
    busy,
    scan: () => call(false),
    apply: () => call(true),
  };
}
