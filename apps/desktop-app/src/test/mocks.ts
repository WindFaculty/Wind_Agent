import { registerAllMocks } from "../app/bootstrap/mocks";
import { registerDecisionTestMocks } from "../features/local-decision/mocks/test-only";
import { registerAgentTestMocks } from "../features/agent/mocks/test-only";
import { clearMockTimers, getMockScene, setMockScene, type MockSceneMode } from "../shared/ipc/mock";
import { isMockMode, setMockMode } from "../shared/ipc/transport";

/**
 * Test entry for the mock backend. Every feature test starts with
 * `setupMockBackend()` so fixtures and scenario switches are deterministic
 * (zero latency, live mode).
 *
 * The agent and Local Decision commands are wired to real backends, so their
 * handlers are test-only. The harness registers them here so every UI test
 * still renders the canon fixtures; the production bootstrap
 * (`app/bootstrap/mocks.ts`) does not.
 */
export function setupMockBackend(scene: MockSceneMode = "live"): void {
  registerAllMocks();
  registerAgentTestMocks();
  registerDecisionTestMocks();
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
