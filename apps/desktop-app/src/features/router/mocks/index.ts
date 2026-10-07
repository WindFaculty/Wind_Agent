/**
 * Router mock aggregator.
 *
 * Branch 05 (`desktop/05-router-dashboard`) owns the telemetry handlers and
 * registers them from `app/bootstrap/mocks.ts`. Branch 06's provider-side
 * handlers are real now; their fixtures are test-only (see `mocks/test-only.ts`)
 * so the mock transport does not shadow the Tauri IPC implementations.
 */
export { registerRouterDashboardMocks } from "./dashboard";
export { registerRouterProviderMocks } from "./providers";
