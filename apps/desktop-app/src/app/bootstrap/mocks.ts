import type { AppStatus } from "../../bindings";
import { registerAgentMocks } from "../../features/agent/mocks";
import { registerAssetsMocks } from "../../features/assets/mocks";
import { registerFilmMocks } from "../../features/film/mocks";
import { registerDecisionMocks } from "../../features/local-decision/mocks";
import { registerProjectsMocks } from "../../features/projects/mocks";
import { registerRouterDashboardMocks } from "../../features/router/mocks";
import { registerSettingsMocks } from "../../features/settings/mocks";
import { registerMockHandler } from "../../shared/ipc/mock";

/**
 * The one place mock handlers are wired.
 *
 * Feature ownership rule: a backend branch deletes its feature's registrar
 * call (and handlers) once the Rust command is real; the command then falls
 * through to Tauri IPC. Nothing else in shared code changes.
 */
export function registerAllMocks(): void {
  registerCoreMocks();
  registerAgentMocks();
  registerAssetsMocks();
  registerFilmMocks();
  registerProjectsMocks();
  registerRouterDashboardMocks();
  registerDecisionMocks();
  registerSettingsMocks();
}

function registerCoreMocks(): void {
  registerMockHandler("app_status", async () => CORE_STATUS);
}

const CORE_STATUS: AppStatus = {
  channel: "stable",
  badge: "MOCK",
  version: "0.1.0",
  build_digest: "mock-build",
  pipe: String.raw`\\.\pipe\wind-mock`,
  data_dir: String.raw`C:\Users\operator\AppData\Local\WindAgent\stable`,
  workspace_root: String.raw`D:\code_ca_nhan\some-project`,
  budget_usd: 20,
  model: "nex-agi/nex-n2.5-mini:free",
  recording_profile: "1080p60",
  config_revision: "mock-rev-1",
};
