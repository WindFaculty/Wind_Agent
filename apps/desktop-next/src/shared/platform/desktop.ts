import { Channel, invoke, isTauri } from "@tauri-apps/api/core";

/** What the desktop app offers to the interface; undefined in a browser. */
export const desktop = isTauri()
  ? {
      invoke,
      Channel,
      /** The folder dialog of Windows. `null` when the user closes it. */
      pickFolder: () => invoke<string | null>("pick_folder"),
    }
  : undefined;
