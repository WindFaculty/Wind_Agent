import { create } from "zustand";
import type { BudgetStatus } from "../generated/protocol";
import type { HostClient } from "../ipc/host";

export interface BudgetStoreState {
  statuses: BudgetStatus[];
  loading: boolean;
  loaded: boolean;
  error?: string;
  load(host: HostClient): Promise<void>;
  reset(): void;
}

export const useBudgetStore = create<BudgetStoreState>()((set) => ({
  statuses: [],
  loading: false,
  loaded: false,

  async load(host) {
    set({ loading: true, error: undefined });
    try {
      const result = await host.call("budgets/status", {});
      set({ statuses: result.budgets, loading: false, loaded: true });
    } catch (error) {
      set({
        loading: false,
        loaded: true,
        error: error instanceof Error ? error.message : String(error),
      });
    }
  },

  reset() {
    set({ statuses: [], loading: false, loaded: false, error: undefined });
  },
}));
