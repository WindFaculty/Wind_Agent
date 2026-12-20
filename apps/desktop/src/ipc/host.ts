import { invoke } from "@tauri-apps/api/core";
import type {
  GatewayClearQuarantineResult,
  GatewayDiagnostics,
  Method,
  MethodTypes,
  UpdateEnvelope,
} from "./client";
import * as bridge from "./client";

/**
 * The slice of the host the UI needs. The Tauri bridge and the in-memory mock
 * host both implement it, so features never branch on the environment.
 */
export interface HostClient {
  readonly mode: "tauri" | "mock";
  call<M extends Method>(method: M, params: MethodTypes[M]["params"]): Promise<MethodTypes[M]["result"]>;
  subscribe(onUpdate: (update: UpdateEnvelope) => void): () => void;
  pickFolder(): Promise<string | null>;
  gatewayDiagnostics?(): Promise<GatewayDiagnostics>;
  gatewayClearQuarantine?(provider_id: string): Promise<GatewayClearQuarantineResult>;
}

const tauriHost: HostClient = {
  mode: "tauri",
  call: bridge.call,
  subscribe: bridge.subscribe,
  async pickFolder() {
    return (await invoke<string | null>("pick_folder")) ?? null;
  },
  gatewayDiagnostics: bridge.gatewayDiagnostics,
  gatewayClearQuarantine: bridge.gatewayClearQuarantine,
};

function runningInTauri(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

let pending: Promise<HostClient> | null = null;

/** Resolve the active host once; the mock is only imported when it is used. */
export function getHost(): Promise<HostClient> {
  pending ??= (async () => {
    // __WINDAGENT_MOCK__ is a build-time constant. In production builds
    // without VITE_WINDAGENT_MOCK=1 the whole mock branch (and its chunk) is
    // removed; in development a plain browser falls back to the mock.
    if (__WINDAGENT_MOCK__ || (import.meta.env.DEV && !runningInTauri())) {
      const { createMockHost } = await import("./mock");
      return createMockHost();
    }
    return tauriHost;
  })();
  return pending;
}
