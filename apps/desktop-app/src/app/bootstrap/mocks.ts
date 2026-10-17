import type { AppStatus } from "../../bindings";
import { registerFilmMocks } from "../../features/film/mocks";
import { registerProjectsMocks } from "../../features/projects/mocks";
import { registerRouterMocks } from "../../features/router/mocks";
import { registerSettingsMocks } from "../../features/settings/mocks";
import { registerMockHandler } from "../../shared/ipc/mock";

/**
 * The one place mock handlers are wired.
 *
 * Feature ownership rule: once a Rust command is real, its mock registrar is
 * test-only and the production command falls through to Tauri IPC.
 */
export function registerAllMocks(): void {
  registerCoreMocks();
  registerFilmMocks();
  registerProjectsMocks();
  registerRouterMocks();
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
