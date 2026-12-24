import { Channel, invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

/** What the desktop app offers to the interface; undefined in a browser. */
export const desktop = isTauri()
  ? {
      invoke,
      Channel,
      /** The folder dialog of Windows. `null` when the user closes it. */
      pickFolder: () => invoke<string | null>("pick_folder"),
      /** Calls back with the `Notification` whose Windows toast was clicked. Returns the way to stop. */
      onOpenNotification(handler: (entry: unknown) => void): () => void {
        const stop = listen("windagent://open-notification", ({ payload }) => handler(payload));
        return () => void stop.then((unlisten) => unlisten());
      },
    }
  : undefined;
