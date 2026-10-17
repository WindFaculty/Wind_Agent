import { registerAllMocks } from "../app/bootstrap/mocks";
import { registerDecisionTestMocks } from "../features/local-decision/mocks/test-only";
import { registerAgentTestMocks } from "../features/agent/mocks/test-only";
import { registerAssetsTestMocks } from "../features/assets/mocks/test-only";
import { registerFilmTestMocks } from "../features/film/mocks/test-only";
import { registerProjectsTestMocks } from "../features/projects/mocks/test-only";
import {
  registerRouterDashboardTestMocks,
  registerRouterProviderTestMocks,
  resetRouterMockState,
} from "../features/router/mocks/test-only";
import { clearMockTimers, getMockScene, setMockScene, type MockSceneMode } from "../shared/ipc/mock";
import { isMockMode, setMockMode } from "../shared/ipc/transport";

/**
 * Test entry for the mock backend. Every feature test starts with
 * setupMockBackend() so fixtures and scenario switches are deterministic
 * (zero latency, live mode).
 *
 * Agent, Local Decision, assets, Film Studio, Projects, and router commands use
 * real Rust backends in production, so their fixtures are registered only by
 * this test harness.
 */
export function setupMockBackend(scene: MockSceneMode = "live"): void {
  registerAllMocks();
  registerAgentTestMocks();
  registerDecisionTestMocks();
  registerAssetsTestMocks();
  registerFilmTestMocks();
  registerProjectsTestMocks();
  resetRouterMockState();
  registerRouterProviderTestMocks();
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
