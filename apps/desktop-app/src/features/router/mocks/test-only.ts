/**
 * Test-only registration for the branch-06 provider commands.
 *
 * Their real backend landed, so `app/bootstrap/mocks.ts` no longer registers
 * them (the renderer would otherwise shadow Tauri IPC in mock mode). Tests that
 * render the Router provider pages call
 * `registerRouterProviderTestMocks()` after `setupMockBackend()`.
 */
export { registerRouterProviderMocks as registerRouterProviderTestMocks } from "./providers";
export { resetRouterMockState } from "./fixtures";
