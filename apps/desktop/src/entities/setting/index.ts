import { useState } from "react";
import { defineLive, updateLive, useClient, useLive, type Client, type Setting, type SettingUpdateParams } from "@/shared/api";
import { serial } from "@/shared/lib/serial";
import { useAction } from "@/shared/lib/useAction";

type Change = Omit<SettingUpdateParams, "expected_revision">;

export const settingLive = defineLive<null, Setting, "setting">({
  key: () => "",
  topic: () => "setting",
  load: async (client) => {
    const { setting, watermark } = await client.setting.get();
    return { data: setting, watermark };
  },
  apply: (_old, event) => event.data,
});

const inOrder = serial();

/** Shown at once, saved in the order the changes were made. `edit` returns the sections to replace. */
export function changeSetting(client: Client, edit: (setting: Setting) => Change): Promise<void> {
  return inOrder(async () => {
    const seen: Setting[] = [];
    const show = (next: Setting) =>
      updateLive(client, settingLive, null, (setting) => (setting.revision > next.revision ? setting : next));
    updateLive(client, settingLive, null, (setting) => {
      seen.push(setting);
      return setting;
    });
    const [old] = seen;
    if (!old) return;
    const sections = edit(old);
    show({ ...old, ...(sections as Partial<Setting>) });
    try {
      show(await client.setting.update({ ...sections, expected_revision: old.revision }));
    } catch (error) {
      // Newer settings from elsewhere arrive as an event and stay.
      show(old);
      throw error;
    }
  });
}

/** Lets agents open and use apps with windows in a virtual machine. The host replaces the whole section. */
export const machineApps =
  (gui: boolean) =>
  ({ vm }: Setting): Change => ({ vm: { ...vm, gui } });

/** Settings of the host. */
export function useSetting() {
  const client = useClient();
  const state = useLive(settingLive, null);
  const { problem, act } = useAction();
  const [save] = useState(() => (edit: (setting: Setting) => Change) => act(() => changeSetting(client, edit)));
  return {
    setting: state.status === "ready" ? state.data : undefined,
    problem: state.status === "error" ? state.error.message : problem,
    save,
  };
}
