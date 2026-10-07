import { registerAllMocks } from "../app/bootstrap/mocks";
import { registerFilmTestMocks } from "../features/film/mocks/test-only";
import { clearMockTimers, getMockScene, setMockScene, type MockSceneMode } from "../shared/ipc/mock";
import { isMockMode, setMockMode } from "../shared/ipc/transport";

/**
 * Test entry for the mock backend. Every feature test starts with
 * `setupMockBackend()` so fixtures and scenario switches are deterministic
 * (zero latency, live mode).
 *
 * Film is registered here rather than in `app/bootstrap/mocks.ts`: its 18
 * commands are real since desktop/03-film-core, so the production bootstrap no
 * longer knows the mocks, and only this test entry does.
 */
export function setupMockBackend(scene: MockSceneMode = "live"): void {
  registerAllMocks();
  registerFilmTestMocks();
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
