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
  save(host: HostClient, settings: HostSettings): Promise<void>;
}

export const useSettingsStore = create<SettingsStoreState>()((set, get) => ({
  settings: { ...DEFAULT_HOST_SETTINGS },
  loaded: false,
  saving: false,

  async load(host, force = false) {
    if (get().loaded && !force) return;
    try {
      const result = await host.call("settings/get", {});
      set({ settings: result.settings, loaded: true, error: undefined });
    } catch (error) {
      set({
        loaded: true,
        error: error instanceof Error ? error.message : String(error),
      });
    }
  },

  async save(host, settings) {
    const previous = get().settings;
    set({ settings, saving: true, error: undefined });
    try {
      const result = await host.call("settings/update", { settings });
      set({ settings: result.settings, saving: false, loaded: true });
    } catch (error) {
      set({
        settings: previous,
        saving: false,
        error: error instanceof Error ? error.message : String(error),
      });
    }
  },
}));
