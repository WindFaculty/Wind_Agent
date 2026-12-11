import { create } from "zustand";
import type { HostSettings } from "../generated/protocol";
import type { HostClient } from "../ipc/host";

export const DEFAULT_HOST_SETTINGS: HostSettings = {
  max_steps: 200,
  command_timeout_s: 120,
  external_agents: [],
  acp_agents: [],
  budgets: [],
  // DES-G5-316 defaults, mirrored from the host's BackgroundSettings/TraySettings.
  background: {
    enabled: true,
    max_parallel_runs: 6,
    per_run_max_turns: 60,
    per_run_max_tokens: 2_000_000,
    per_run_timeout_secs: 1800,
  },
  tray: {
    close_to_tray: true,
    autostart: false,
    notify_needs_approval: true,
    notify_failed: true,
    notify_done: true,
  },
};

const MAX_COMMAND_TIMEOUT_SECONDS = 1800;
let settingsWrites: Promise<unknown> = Promise.resolve();
let loadRevision = 0;

function queueSettingsWrite<T>(write: () => Promise<T>): Promise<T> {
  const result = settingsWrites.then(async () => {
    ++loadRevision;
    try {
      return await write();
    } finally {
      ++loadRevision;
    }
  });
  settingsWrites = result.catch(() => {});
  return result;
}

export function clampCommandTimeout(value: number): number {
  if (!Number.isFinite(value)) return DEFAULT_HOST_SETTINGS.command_timeout_s;
  return Math.min(MAX_COMMAND_TIMEOUT_SECONDS, Math.max(1, Math.round(value)));
}

export function clampMaxSteps(value: number): number {
  if (!Number.isFinite(value)) return DEFAULT_HOST_SETTINGS.max_steps;
  return Math.max(1, Math.round(value));
}

export interface SettingsStoreState {
  settings: HostSettings;
  loaded: boolean;
  saving: boolean;
  error?: string;
  load(host: HostClient, force?: boolean): Promise<void>;
  save(host: HostClient, update: (settings: HostSettings) => HostSettings): Promise<void>;
  updateFresh(host: HostClient, update: (settings: HostSettings) => HostSettings): Promise<HostSettings>;
  setBackgroundEnabled(host: HostClient, enabled: boolean): Promise<boolean>;
}

export const useSettingsStore = create<SettingsStoreState>()((set, get) => ({
  settings: { ...DEFAULT_HOST_SETTINGS },
  loaded: false,
  saving: false,

  async load(host, force = false) {
    if (get().loaded && !force) return;
    const revision = ++loadRevision;
    try {
      const result = await host.call("settings/get", {});
      if (revision === loadRevision && !get().saving) {
        set({ settings: result.settings, loaded: true, error: undefined });
      }
    } catch (error) {
      if (revision !== loadRevision || get().saving) return;
      set({
        loaded: true,
        error: error instanceof Error ? error.message : String(error),
      });
    }
  },

  async save(host, update) {
    try {
      await get().updateFresh(host, update);
    } catch {
      // updateFresh records the failure for callers that read store.error.
    }
  },

  updateFresh(host, update) {
    return queueSettingsWrite(async () => {
      set({ saving: true, error: undefined });
      try {
        const { settings: current } = await host.call("settings/get", {});
        const { settings } = await host.call("settings/update", { settings: update(current) });
        set({ settings, loaded: true });
        return settings;
      } catch (error) {
        set({ error: error instanceof Error ? error.message : String(error) });
        throw error;
      } finally {
        set({ saving: false });
      }
    });
  },

  setBackgroundEnabled(host, enabled) {
    return queueSettingsWrite(async () => {
      set({ saving: true, error: undefined });
      try {
        const result = await host.call("background/set_enabled", { enabled });
        set((state) => ({ settings: {
          ...state.settings,
          background: { ...state.settings.background, enabled: result.enabled },
        } }));
        return result.enabled;
      } finally {
        set({ saving: false });
      }
    });
  },
}));
