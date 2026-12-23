import { Channel, invoke, isTauri } from "@tauri-apps/api/core";

/** What the desktop app offers to the interface; undefined in a browser. */
export const desktop = isTauri() ? { invoke, Channel } : undefined;
