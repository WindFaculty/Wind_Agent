import { create } from "zustand";
import { useMemo } from "react";
import type { HostSettings, ModelCatalogEntry, ModelRef } from "../generated/protocol";
import { modelRefKey } from "../features/models/autoModel";
import { CODEX_ID } from "../features/models/providers";
import { useSettingsStore } from "./settingsStore";

export function isFree(model: ModelCatalogEntry) {
  return !!(model.free || model.local);
}

type Selection = Pick<HostSettings, "disabled_models" | "enabled_paid_models">;

function requiresApiOptIn(model: ModelCatalogEntry) {
  return !isFree(model) && model.provider_id !== CODEX_ID;
}

export function disabledKeys(models: ModelCatalogEntry[], settings: Selection) {
  const paid = new Set(settings.enabled_paid_models?.map(modelRefKey));
  const disabled = new Set(settings.disabled_models?.map(modelRefKey));
  for (const model of models) {
    if (requiresApiOptIn(model) && !paid.has(modelRefKey(model))) disabled.add(modelRefKey(model));
  }
  return disabled;
}

export function setModelEnabled(settings: HostSettings, model: ModelCatalogEntry, enabled: boolean) {
  const other = (m: ModelRef) => modelRefKey(m) !== modelRefKey(model);
  const disabled = settings.disabled_models?.filter(other) ?? [];
  const paid = settings.enabled_paid_models?.filter(other) ?? [];
  const ref = { provider_id: model.provider_id, model_id: model.model_id };
  if (!enabled) disabled.push(ref);
  else if (requiresApiOptIn(model)) paid.push(ref);
  return { ...settings, disabled_models: disabled, enabled_paid_models: paid };
}

export function selectFreeModels(settings: HostSettings, models: ModelCatalogEntry[]) {
  const free = new Set(models.filter(isFree).map(modelRefKey));
  return { ...settings, disabled_models: settings.disabled_models?.filter(m => !free.has(modelRefKey(m))) };
}

export function disableAllModels(settings: HostSettings, models: ModelCatalogEntry[]) {
  const catalogKeys = new Set(models.map(modelRefKey));
  const disabledByKey = new Map<string, ModelRef>();
  for (const ref of settings.disabled_models ?? []) {
    disabledByKey.set(modelRefKey(ref), ref);
  }
  for (const model of models) {
    if (!requiresApiOptIn(model)) {
      const key = modelRefKey(model);
      if (!disabledByKey.has(key)) {
        disabledByKey.set(key, { provider_id: model.provider_id, model_id: model.model_id });
      }
    }
  }
  const enabledPaid = settings.enabled_paid_models?.filter(m => !catalogKeys.has(modelRefKey(m))) ?? [];
  return {
    ...settings,
    disabled_models: [...disabledByKey.values()],
    enabled_paid_models: enabledPaid,
  };
}

export function useDisabledKeys() {
  const models = useCatalogStore(state => state.models);
  const settings = useSettingsStore(state => state.settings);
  return useMemo(() => disabledKeys(models, settings), [models, settings]);
}

export function useEnabledModels() {
  const models = useCatalogStore(state => state.models);
  const disabled = useDisabledKeys();
  return useMemo(() => models.filter(m => !disabled.has(modelRefKey(m))), [models, disabled]);
}

export interface CatalogStoreState {
  models: ModelCatalogEntry[];
  loading: boolean;
  loaded: boolean;
  setModels(models: ModelCatalogEntry[]): void;
  setLoading(loading: boolean): void;
  reset(): void;
}

export const useCatalogStore = create<CatalogStoreState>()((set) => ({
  models: [],
  loading: false,
  loaded: false,

  setModels(models) {
    set({ models, loading: false, loaded: true });
  },

  setLoading(loading) {
    set({ loading });
  },

  reset() {
    set({ models: [], loading: false, loaded: false });
  },
}));
