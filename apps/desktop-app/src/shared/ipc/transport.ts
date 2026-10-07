/**
 * The transport seam (`wind_agent_v1.md` sections 5 and 46).
 *
 * React feature → Feature API → Desktop client → DesktopTransport
 *                                                   ├── Mock (Foundation)
 *                                                   └── Tauri IPC (backend branches)
 *
 * The UI never knows which side answered. Dispatch rule, per command:
 *
 *   1. mock mode on (Foundation default) AND a mock handler is registered → mock
 *   2. otherwise → Tauri IPC
 *
 * A backend branch wires a feature by *removing* its mock handlers: the
 * command then falls through to Tauri automatically. No shared file edits.
 */
import type { CommandArgs, CommandMap, CommandName } from "../../bindings";
import type { DesktopEventHandler, DesktopEventName } from "../types/events";

export interface DesktopTransport {
  invoke<C extends CommandName>(command: C, args: CommandArgs[C]): Promise<CommandMap[C]>;
  subscribe<K extends DesktopEventName>(name: K, handler: DesktopEventHandler<K>): () => void;
}

const MODE_KEY = "windagent.transport-mode.v1";

let mockEnabled = true;

try {
  const stored = globalThis.localStorage?.getItem(MODE_KEY);
  if (stored === "real") mockEnabled = false;
} catch {
  // No storage (tests, SSR); keep the Foundation default.
}

export function isMockMode(): boolean {
  return mockEnabled;
}

export function setMockMode(enabled: boolean): void {
  mockEnabled = enabled;
  try {
    globalThis.localStorage?.setItem(MODE_KEY, enabled ? "mock" : "real");
  } catch {
    // Storage is best-effort.
  }
  for (const listener of modeListeners) listener();
}

const modeListeners = new Set<() => void>();

/** Notified whenever the transport mode flips (react-query refetches on it). */
export function onTransportModeChange(listener: () => void): () => void {
  modeListeners.add(listener);
  return () => modeListeners.delete(listener);
}
