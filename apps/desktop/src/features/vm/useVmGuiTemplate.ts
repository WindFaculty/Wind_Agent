import { useEffect, useState } from "react";
import type { VmGuiTemplateResult } from "../../generated/protocol";
import { activeHost } from "../../state/runtime";

/** Chu kỳ poll trạng thái khi template đang build. */
export const GUI_TEMPLATE_POLL_MS = 3000;

export interface VmGuiTemplateHook {
  template: VmGuiTemplateResult | undefined;
  error: string | undefined;
  building: boolean;
  busy: boolean;
  build: () => Promise<void>;
  reload: () => void;
}

/** Đọc trạng thái template GUI và poll 3 giây khi đang build. */
export function useVmGuiTemplate(): VmGuiTemplateHook {
  const [template, setTemplate] = useState<VmGuiTemplateResult | undefined>(undefined);
  const [error, setError] = useState<string | undefined>(undefined);
  const [busy, setBusy] = useState(false);
  const [tick, setTick] = useState(0);

  useEffect(() => {
    let cancelled = false;
    let timer: number | undefined;
    const load = async () => {
      try {
        const next = await activeHost().call("vm/gui_template", { build: false });
        if (cancelled) return;
        setTemplate(next);
        setError(undefined);
        if (next.state === "building") {
          timer = window.setTimeout(() => void load(), GUI_TEMPLATE_POLL_MS);
        }
      } catch (e) {
        if (cancelled) return;
        setError(e instanceof Error ? e.message : String(e));
      }
    };
    void load();
    return () => {
      cancelled = true;
      if (timer !== undefined) window.clearTimeout(timer);
    };
  }, [tick]);

  const build = async () => {
    setBusy(true);
    try {
      const next = await activeHost().call("vm/gui_template", { build: true });
      setTemplate(next);
      setError(undefined);
      setTick((value) => value + 1);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  return {
    template,
    error,
    building: template?.state === "building",
    busy,
    build,
    reload: () => setTick((value) => value + 1),
  };
}
