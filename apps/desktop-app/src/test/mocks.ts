import { registerAllMocks } from "../app/bootstrap/mocks";
import { registerAssetsTestMocks } from "../features/assets/mocks/test-only";
import { clearMockTimers, getMockScene, setMockScene, type MockSceneMode } from "../shared/ipc/mock";
import { isMockMode, setMockMode } from "../shared/ipc/transport";

/**
 * Test entry for the mock backend. Every feature test starts with
 * `setupMockBackend()` so fixtures and scenario switches are deterministic
 * (zero latency, live mode).
 *
 * The asset commands are real Rust commands in production, so their handlers
 * are not part of `registerAllMocks()`; the feature's test-only registrar keeps
 * `app.test.tsx` and `assets.test.tsx` fixture-backed.
 */
export function setupMockBackend(scene: MockSceneMode = "live"): void {
  registerAllMocks();
  registerAssetsTestMocks();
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
