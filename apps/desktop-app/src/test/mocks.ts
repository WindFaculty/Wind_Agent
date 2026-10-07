import { registerAllMocks } from "../app/bootstrap/mocks";
import { registerRouterDashboardTestMocks } from "../features/router/mocks/test-only";
import { clearMockTimers, getMockScene, setMockScene, type MockSceneMode } from "../shared/ipc/mock";
import { isMockMode, setMockMode } from "../shared/ipc/transport";

/**
 * Test entry for the mock backend. Every feature test starts with
 * `setupMockBackend()` so fixtures and scenario switches are deterministic
 * (zero latency, live mode).
 *
 * The router telemetry handlers are wired commands, so their mocks are only
 * registered here (`desktop/05-router-dashboard`), not in production bootstrap.
 */
export function setupMockBackend(scene: MockSceneMode = "live"): void {
  registerAllMocks();
  registerRouterDashboardTestMocks();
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
