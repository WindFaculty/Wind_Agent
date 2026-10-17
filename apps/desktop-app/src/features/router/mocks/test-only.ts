/**
 * Test-only entry for the router mocks. All 14 V1 router commands are real, so
 * production bootstrap never registers these handlers; `src/test/mocks.ts`
 * does, so the React pages keep rendering canon fixtures.
 */
export { registerRouterProviderMocks as registerRouterProviderTestMocks } from "./providers";
export { registerRouterDashboardMocks as registerRouterDashboardTestMocks } from "./dashboard";
export { resetRouterMockState } from "./fixtures";
