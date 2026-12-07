import { create } from "zustand";
import type { ModelCatalogEntry } from "../generated/protocol";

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
