import { create } from "zustand";
import type { ModelRef } from "../generated/protocol";

export interface SettingsValues {
  defaultModel: ModelRef | null;
  summaryModel: ModelRef | null;
  maxSteps: number;
  commandTimeoutSeconds: number;
  worktreeCheckCommand: string;
  language: "vi";
}

export const DEFAULT_SETTINGS: SettingsValues = {
  defaultModel: null,
  summaryModel: null,
  maxSteps: 200,
  commandTimeoutSeconds: 120,
  worktreeCheckCommand: "",
  language: "vi",
};

const STORAGE_KEY = "windagent.settings.v1";
const MAX_COMMAND_TIMEOUT_SECONDS = 1800;

export function clampCommandTimeout(value: number): number {
  if (!Number.isFinite(value)) return DEFAULT_SETTINGS.commandTimeoutSeconds;
  return Math.min(MAX_COMMAND_TIMEOUT_SECONDS, Math.max(1, Math.round(value)));
}

export function clampMaxSteps(value: number): number {
  if (!Number.isFinite(value)) return DEFAULT_SETTINGS.maxSteps;
  return Math.max(1, Math.round(value));
}

function isModelRef(value: unknown): value is ModelRef {
  if (typeof value !== "object" || value === null) return false;
  const record = value as Record<string, unknown>;
  return typeof record.provider_id === "string" && typeof record.model_id === "string";
}

function readStored(): SettingsValues {
  if (typeof localStorage === "undefined") return { ...DEFAULT_SETTINGS };
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (!raw) return { ...DEFAULT_SETTINGS };
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed !== "object" || parsed === null) return { ...DEFAULT_SETTINGS };
    const record = parsed as Record<string, unknown>;
    return {
      defaultModel: isModelRef(record.defaultModel) ? record.defaultModel : null,
      summaryModel: isModelRef(record.summaryModel) ? record.summaryModel : null,
      maxSteps:
        typeof record.maxSteps === "number" ? clampMaxSteps(record.maxSteps) : DEFAULT_SETTINGS.maxSteps,
      commandTimeoutSeconds:
        typeof record.commandTimeoutSeconds === "number"
          ? clampCommandTimeout(record.commandTimeoutSeconds)
          : DEFAULT_SETTINGS.commandTimeoutSeconds,
      worktreeCheckCommand:
        typeof record.worktreeCheckCommand === "string" ? record.worktreeCheckCommand : "",
      language: "vi",
    };
  } catch {
    return { ...DEFAULT_SETTINGS };
  }
}

export interface SettingsStoreState extends SettingsValues {
  update(patch: Partial<SettingsValues>): void;
  reset(): void;
}

function persist(state: SettingsValues): void {
  if (typeof localStorage === "undefined") return;
  try {
    localStorage.setItem(
      STORAGE_KEY,
      JSON.stringify({
        defaultModel: state.defaultModel,
        summaryModel: state.summaryModel,
        maxSteps: state.maxSteps,
        commandTimeoutSeconds: state.commandTimeoutSeconds,
        worktreeCheckCommand: state.worktreeCheckCommand,
        language: state.language,
      }),
    );
  } catch {
    // Storage can be unavailable (private mode); settings stay in memory.
  }
}

export const useSettingsStore = create<SettingsStoreState>()((set) => ({
  ...readStored(),

  update(patch) {
    set((state) => {
      const next: SettingsStoreState = {
        ...state,
        ...patch,
        maxSteps: patch.maxSteps === undefined ? state.maxSteps : clampMaxSteps(patch.maxSteps),
        commandTimeoutSeconds:
          patch.commandTimeoutSeconds === undefined
            ? state.commandTimeoutSeconds
            : clampCommandTimeout(patch.commandTimeoutSeconds),
        language: "vi",
      };
      persist(next);
      return next;
    });
  },

  reset() {
    const next = { ...DEFAULT_SETTINGS };
    persist(next);
    set(next);
  },
}));
