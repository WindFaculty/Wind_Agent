import { registerAllMocks } from "../app/bootstrap/mocks";
import { registerAgentTestMocks } from "../features/agent/mocks/test-only";
import { clearMockTimers, getMockScene, setMockScene, type MockSceneMode } from "../shared/ipc/mock";
import { isMockMode, setMockMode } from "../shared/ipc/transport";

/**
 * Test entry for the mock backend. Every feature test starts with
 * `setupMockBackend()` so fixtures and scenario switches are deterministic
 * (zero latency, live mode).
 *
 * The agent feature's commands are wired to the real host, so its handlers are
 * test-only (`features/agent/mocks/test-only.ts`). The harness registers them
 * here so every UI test still renders the canon fixtures; the production
 * bootstrap (`app/bootstrap/mocks.ts`) does not.
 */
export function setupMockBackend(scene: MockSceneMode = "live"): void {
  registerAllMocks();
  registerAgentTestMocks();
  setMockMode(true);
  setMockScene({ mode: scene, latencyMs: 0 });
}

export function teardownMockBackend(): void {
  clearMockTimers();
  setMockScene({ mode: "live", latencyMs: 0 });
}

export function currentMockScene(): string {
  return getMockScene().mode;
}

export { setMockScene, isMockMode, setMockMode };
