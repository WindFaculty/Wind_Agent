/**
 * The mock backend.
 *
 * Structure mirrors the real one: a command registry plus an event bus. Feature
 * folders own their fixtures and handlers (`features/<f>/mocks/`), and register
 * them from `app/bootstrap/mocks.ts`; this module is only the engine.
 *
 * The scenario switch is how the ten global UX states stay demoable and
 * testable without a real host (`wind_agent_v1.md` section 17).
 */
import { AppError, type AppErrorCode } from "../types/common";
import type { DesktopEvent, DesktopEventHandler, DesktopEventName } from "../types/events";

export type MockHandler = (query: unknown) => Promise<unknown>;

const handlers = new Map<string, MockHandler>();

export function registerMockHandler(command: string, handler: MockHandler): void {
  handlers.set(command, handler);
}

export function hasMockHandler(command: string): boolean {
  return handlers.has(command);
}

export function mockHandlerCount(): number {
  return handlers.size;
}

/** Only for tests: clears the registry between mounts. */
export function resetMockHandlers(): void {
  handlers.clear();
}

// ---------------------------------------------------------------------------
// Scenario simulation
// ---------------------------------------------------------------------------

export type MockSceneMode =
  | "live"
  | "loading"
  | "empty"
  | "partial"
  | "offline"
  | "degraded"
  | "error"
  | "permission_required"
  | "unavailable";

const SCENE_KEY = "windagent.mock-scene.v1";

const sceneFailureCodes: Partial<Record<MockSceneMode, AppErrorCode>> = {
  offline: "OFFLINE",
  degraded: "DEGRADED",
  error: "INTERNAL",
  permission_required: "PERMISSION_REQUIRED",
  unavailable: "UNAVAILABLE",
};

export interface MockScene {
  mode: MockSceneMode;
  /** Artificial latency in ms for every mock command. */
  latencyMs: number;
}

let scene: MockScene = { mode: "live", latencyMs: 120 };

try {
  const stored = globalThis.localStorage?.getItem(SCENE_KEY);
  if (stored) {
    const parsed = JSON.parse(stored) as Partial<MockScene>;
    if (parsed.mode) scene = { mode: parsed.mode, latencyMs: parsed.latencyMs ?? 120 };
  }
} catch {
  // Defaults are fine.
}

const sceneListeners = new Set<() => void>();

export function getMockScene(): MockScene {
  return scene;
}

export function setMockScene(next: Partial<MockScene>): void {
  scene = { ...scene, ...next };
  try {
    globalThis.localStorage?.setItem(SCENE_KEY, JSON.stringify(scene));
  } catch {
    // Storage is best-effort.
  }
  for (const listener of sceneListeners) listener();
}

export function onMockSceneChange(listener: () => void): () => void {
  sceneListeners.add(listener);
  return () => sceneListeners.delete(listener);
}

/** True while the scenario asks list handlers to trim their fixtures. */
export function sceneTrimsToEmpty(): boolean {
  return scene.mode === "empty";
}

/** True while the scenario asks list handlers to return a partial page. */
export function sceneTrimsToPartial(): boolean {
  return scene.mode === "partial";
}

export function sceneCode(): AppErrorCode | null {
  return sceneFailureCodes[scene.mode] ?? null;
}

/**
 * Handlers call this to honour the scenario switch. Returns the fixture
 * untouched in live/loading modes, an empty list in `empty`, and the first
 * third (at least one) in `partial`.
 */
export function scenarioList<T>(items: T[]): T[] {
  if (sceneTrimsToEmpty()) return [];
  if (sceneTrimsToPartial()) return items.slice(0, Math.max(1, Math.floor(items.length / 3)));
  return items;
}

// ---------------------------------------------------------------------------
// Mock event bus
// ---------------------------------------------------------------------------

const listeners = new Map<DesktopEventName, Set<DesktopEventHandler<DesktopEventName>>>();
let sequence = 0;

export function emitMockEvent<K extends DesktopEventName>(
  name: K,
  payload: DesktopEvent<K>["payload"],
): void {
  sequence += 1;
  const event: DesktopEvent<K> = { name, seq: sequence, at: Date.now(), payload };
  const bucket = listeners.get(name);
  if (!bucket) return;
  for (const listener of bucket) {
    (listener as DesktopEventHandler<K>)(event);
  }
}

export function subscribeMockEvent<K extends DesktopEventName>(
  name: K,
  handler: DesktopEventHandler<K>,
): () => void {
  let bucket = listeners.get(name);
  if (!bucket) {
    bucket = new Set();
    listeners.set(name, bucket);
  }
  bucket.add(handler as DesktopEventHandler<DesktopEventName>);
  return () => {
    bucket?.delete(handler as DesktopEventHandler<DesktopEventName>);
  };
}

const pendingTimers = new Set<ReturnType<typeof setTimeout>>();

/** Schedules a mock event; timers are tracked so tests can clear them. */
export function scheduleMockEvent<K extends DesktopEventName>(
  delayMs: number,
  name: K,
  payload: DesktopEvent<K>["payload"],
): void {
  const timer = setTimeout(() => {
    pendingTimers.delete(timer);
    emitMockEvent(name, payload);
  }, delayMs);
  pendingTimers.add(timer);
}

export function clearMockTimers(): void {
  for (const timer of pendingTimers) clearTimeout(timer);
  pendingTimers.clear();
  tickers.clear();
}

// ---------------------------------------------------------------------------
// Tickers (continuous mock producers: router traffic, decision records, ...)
// ---------------------------------------------------------------------------

const tickers = new Set<string>();

/**
 * Idempotent recurring producer. Used by feature mocks that own a continuous
 * stream (Router requests, Local Decision records). Listeners that are absent
 * simply receive nothing — `emitMockEvent` drops events with no subscribers.
 */
export function ensureMockTicker(id: string, everyMs: number, tick: () => void): void {
  if (tickers.has(id)) return;
  tickers.add(id);
  const loop = () => {
    const timer = setTimeout(() => {
      pendingTimers.delete(timer);
      if (!tickers.has(id)) return;
      tick();
      loop();
    }, everyMs);
    pendingTimers.add(timer);
  };
  loop();
}

export function stopMockTicker(id: string): void {
  tickers.delete(id);
}

// ---------------------------------------------------------------------------
// Dispatch
// ---------------------------------------------------------------------------

export async function invokeMock<C extends string>(command: C, query: unknown): Promise<unknown> {
  const failure = sceneCode();
  if (failure) {
    throw new AppError({
      code: failure,
      message: mockFailureMessage(failure),
      retryable: failure !== "PERMISSION_REQUIRED",
    });
  }

  const handler = handlers.get(command);
  if (!handler) {
    throw new AppError({
      code: "UNAVAILABLE",
      message: `mock handler for \`${command}\` is not registered`,
      hint: "add a handler in the owning feature's mocks/ or run in real transport mode",
      retryable: false,
    });
  }

  if (scene.mode === "loading") {
    // Long enough that any page shows its skeleton; the scenario switch
    // short-circuits it because the promise below still resolves.
    await delay(Math.max(scene.latencyMs, 0));
  } else if (scene.latencyMs > 0) {
    await delay(scene.latencyMs);
  }

  try {
    return await handler(query);
  } catch (error) {
    if (error instanceof AppError) throw error;
    throw new AppError({
      code: "INTERNAL",
      message: error instanceof Error ? error.message : String(error),
      retryable: true,
    });
  }
}

function mockFailureMessage(code: AppErrorCode): string {
  switch (code) {
    case "OFFLINE":
      return "The host is not reachable (simulated).";
    case "DEGRADED":
      return "The runtime is running degraded (simulated).";
    case "PERMISSION_REQUIRED":
      return "This data requires an operator permission grant (simulated).";
    case "UNAVAILABLE":
      return "This capability is unavailable on this machine (simulated).";
    default:
      return "The mock backend returned an error (simulated).";
  }
}

function delay(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}
