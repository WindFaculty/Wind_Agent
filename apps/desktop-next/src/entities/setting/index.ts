import { useEffect, useRef, useState } from "react";
import { isApiError, useClient, type Setting, type SettingUpdateParams } from "@/shared/api";
import { serial } from "@/shared/lib/serial";
import { useAction } from "@/shared/lib/useAction";

type Change = Omit<SettingUpdateParams, "expected_revision">;

/** Host settings while a screen shows them. The host does not announce changes, so they are read on opening. */
export function useSetting() {
  const client = useClient();
  const { problem, act } = useAction();
  const [setting, setSetting] = useState<Setting>();
  const latest = useRef<Setting>(undefined);
  const [inOrder] = useState(serial);

  const show = (next: Setting) => {
    latest.current = next;
    setSetting(next);
  };
  useEffect(() => {
    void act(async () => show(await client.setting.get()));
  }, [client]);

  /** `change` gets the newest settings and returns the sections to replace. */
  const save = (change: (setting: Setting) => Change) =>
    act(() =>
      inOrder(async () => {
        const old = latest.current;
        if (!old) return;
        const sections = change(old);
        show({ ...old, ...(sections as Partial<Setting>) });
        try {
          show(await client.setting.update({ ...sections, expected_revision: old.revision }));
        } catch (error) {
          show(isApiError(error, "conflict") ? await client.setting.get() : old);
          throw error;
        }
      }),
    );
  return { setting, problem, save };
}
