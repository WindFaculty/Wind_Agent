/**
 * Mock handlers for this feature; registered from app/bootstrap/mocks.ts.
 * Owner: desktop/07-settings
 *
 * The fixture is realistic on purpose: every descriptor carries the audit
 * metadata from `wind_agent_v1.md` section 36, and the settings the audit
 * flagged as written-but-never-consumed (budget ceiling, privacy mode, log
 * directory, integration paths) say so via `notConsumedReason`.
 */
import type {
  AboutInfo,
  ResetSectionRequest,
  SettingDescriptor,
  SettingsCatalog,
  SettingsSection,
  SetSettingRequest,
  StorageReport,
  UpdateStatus,
} from "../../../shared/types/settings";
import { registerMockHandler, sceneTrimsToEmpty } from "../../../shared/ipc/mock";

/* ------------------------------------------------------------- fixture -- */

interface SettingInit extends Omit<SettingDescriptor, "scope" | "source" | "requiresRestart" | "hotReload" | "owner"> {
  scope?: SettingDescriptor["scope"];
  source?: SettingDescriptor["source"];
  requiresRestart?: boolean;
  hotReload?: boolean;
  owner?: string;
}

function setting(init: SettingInit): SettingDescriptor {
  return {
    scope: "app",
    source: "app-json",
    requiresRestart: false,
    hotReload: false,
    owner: "desktop shell",
    ...init,
  };
}

const AUDIT = "audit 2026-10-06, docs/desktop/BASELINE.md";

function buildSections(): SettingsSection[] {
  return [
    {
      id: "general",
      label: "General",
      description: "Language, startup behaviour and the first page the shell opens.",
      settings: [
        setting({
          key: "general.language",
          label: "Language",
          description: "Interface language for the desktop shell.",
          valueType: "select",
          value: "en",
          requiresRestart: true,
          options: [
            { label: "English", value: "en" },
            { label: "Tiếng Việt", value: "vi" },
            { label: "日本語", value: "ja" },
          ],
        }),
        setting({
          key: "general.startupBehavior",
          label: "On startup",
          description: "What the shell opens when the app launches; takes effect on the next launch.",
          valueType: "select",
          value: "lastWorkspace",
          hotReload: true,
          options: [
            { label: "Last workspace", value: "lastWorkspace" },
            { label: "Overview", value: "overview" },
            { label: "Restore previous session", value: "restoreSession" },
          ],
        }),
        setting({
          key: "general.defaultPage",
          label: "Default page",
          description: "Fallback page when no workspace state exists yet.",
          valueType: "select",
          value: "overview",
          options: [
            { label: "Overview", value: "overview" },
            { label: "Agent", value: "agent" },
            { label: "Projects", value: "projects" },
          ],
        }),
      ],
    },
    {
      id: "workspace",
      label: "Workspace",
      description: "Default locations for projects and the shared asset library.",
      settings: [
        setting({
          key: "workspace.defaultProjectDirectory",
          label: "Default project directory",
          description: "Where new projects are created.",
          valueType: "path",
          value: String.raw`D:\code_ca_nhan\some-project`,
          owner: "projects",
        }),
        setting({
          key: "workspace.assetLibraryLocation",
          label: "Asset library location",
          description: "Shared asset registry root used by every feature.",
          valueType: "path",
          value: String.raw`D:\code_ca_nhan\some-project\assets`,
          owner: "assets",
        }),
      ],
    },
    {
      id: "storage",
      label: "Storage",
      description: "Where runtime data, caches, assets and recordings live.",
      settings: [
        setting({
          key: "storage.runtimeDataPath",
          label: "Runtime data",
          description: "Host state, database and logs.",
          valueType: "path",
          value: String.raw`C:\Users\operator\AppData\Local\WindAgent\stable`,
          scope: "runtime",
          owner: "wind host",
        }),
        setting({
          key: "storage.cachePath",
          label: "Cache",
          description: "Model and render caches; safe to clear.",
          valueType: "path",
          value: String.raw`C:\Users\operator\AppData\Local\WindAgent\stable\cache`,
          scope: "runtime",
          owner: "wind host",
        }),
        setting({
          key: "storage.assetStorePath",
          label: "Asset store",
          description: "Content-addressed store behind the asset registry.",
          valueType: "path",
          value: String.raw`D:\code_ca_nhan\some-project\assets`,
          owner: "assets",
        }),
        setting({
          key: "storage.recordingOutputPath",
          label: "Recording output",
          description: "Default destination for captures and renders.",
          valueType: "path",
          value: String.raw`D:\code_ca_nhan\some-project\recordings`,
          owner: "recording service",
        }),
      ],
    },
    {
      id: "runtime",
      label: "Runtime",
      description: "Host status, execution mode and agent limits.",
      settings: [
        setting({
          key: "runtime.hostStatus",
          label: "Host status",
          description: "Liveness reported by the host process itself.",
          valueType: "string",
          value: "idle",
          scope: "runtime",
          source: "runtime-state",
          owner: "wind host",
        }),
        setting({
          key: "runtime.mode",
          label: "Runtime mode",
          description: "How model calls are routed: local first, provider first, or manual.",
          valueType: "select",
          value: "local-first",
          scope: "runtime",
          requiresRestart: true,
          owner: "router",
          options: [
            { label: "Local first", value: "local-first" },
            { label: "Provider first", value: "provider-first" },
            { label: "Manual", value: "manual" },
          ],
        }),
        setting({
          key: "runtime.workerDefaults",
          label: "Worker defaults",
          description: "Default number of subagent workers per mission.",
          valueType: "number",
          value: 4,
          scope: "runtime",
          requiresRestart: true,
          owner: "agent runtime",
        }),
        setting({
          key: "runtime.maxConcurrency",
          label: "Max concurrency",
          description: "Upper bound on concurrent executions.",
          valueType: "number",
          value: 3,
          scope: "runtime",
          hotReload: true,
          owner: "agent runtime",
        }),
        setting({
          key: "runtime.budgetCeilingUsd",
          label: "Budget ceiling",
          description: "Monthly spend ceiling in USD, stored for the operator.",
          valueType: "number",
          value: 20,
          owner: "wind host budget guard",
          notConsumedReason: `The host never reads budget_usd: the ceiling is written to app.json but no runtime path enforces it (${AUDIT}).`,
        }),
      ],
    },
    {
      id: "appearance",
      label: "Appearance",
      description: "Theme, density and shell layout.",
      settings: [
        setting({
          key: "appearance.theme",
          label: "Theme",
          description: "Dark or light shell. Wired to global UI state.",
          valueType: "select",
          value: "dark",
          hotReload: true,
          options: [
            { label: "Dark", value: "dark" },
            { label: "Light", value: "light" },
          ],
        }),
        setting({
          key: "appearance.density",
          label: "Density",
          description: "Row height and spacing across dense tables.",
          valueType: "select",
          value: "comfortable",
          hotReload: true,
          options: [
            { label: "Comfortable", value: "comfortable" },
            { label: "Compact", value: "compact" },
          ],
        }),
        setting({
          key: "appearance.sidebarCollapsed",
          label: "Sidebar collapsed",
          description: "Collapse the primary sidebar. Wired to global UI state.",
          valueType: "boolean",
          value: false,
          hotReload: true,
        }),
      ],
    },
    {
      id: "recording",
      label: "Recording",
      description: "Capture defaults for screen, microphone and system audio.",
      settings: [
        setting({
          key: "recording.resolution",
          label: "Resolution",
          description: "Capture canvas used by the recording service.",
          valueType: "select",
          value: "1920x1080",
          owner: "recording service",
          options: [
            { label: "1280×720", value: "1280x720" },
            { label: "1920×1080", value: "1920x1080" },
            { label: "2560×1440", value: "2560x1440" },
            { label: "3840×2160", value: "3840x2160" },
          ],
        }),
        setting({
          key: "recording.fps",
          label: "Frame rate",
          description: "Capture frame rate.",
          valueType: "number",
          value: 60,
          owner: "recording service",
        }),
        setting({
          key: "recording.encoder",
          label: "Encoder",
          description: "FFmpeg encoder used for capture and export.",
          valueType: "select",
          value: "h264_nvenc",
          owner: "ffmpeg",
          options: [
            { label: "H.264 (NVENC)", value: "h264_nvenc" },
            { label: "H.264 (x264)", value: "h264_x264" },
            { label: "HEVC (NVENC)", value: "hevc_nvenc" },
          ],
        }),
        setting({
          key: "recording.microphone",
          label: "Microphone",
          description: "Input device for narration.",
          valueType: "select",
          value: "default",
          owner: "recording service",
          options: [
            { label: "System default", value: "default" },
            { label: "None", value: "none" },
          ],
        }),
        setting({
          key: "recording.systemAudio",
          label: "System audio",
          description: "Record desktop audio alongside video.",
          valueType: "boolean",
          value: false,
          owner: "recording service",
        }),
        setting({
          key: "recording.outputDirectory",
          label: "Output directory",
          description: "Where recording takes are written.",
          valueType: "path",
          value: String.raw`D:\code_ca_nhan\some-project\recordings`,
          owner: "recording service",
        }),
      ],
    },
    {
      id: "integrations",
      label: "Integrations",
      description: "External tool paths. Unreachable integrations are marked unavailable, not silently saved.",
      settings: [
        setting({
          key: "integrations.unrealPath",
          label: "Unreal Engine",
          description: "UnrealEditor executable used by the Unreal adapter.",
          valueType: "path",
          value: String.raw`C:\Program Files\Epic Games\UE_5.4\Engine\Binaries\Win64\UnrealEditor.exe`,
          scope: "integration",
          owner: "unreal adapter",
          notConsumedReason: `No adapter entry exists in config/integrations.toml; the path is stored but never probed (${AUDIT}).`,
        }),
        setting({
          key: "integrations.davinciPath",
          label: "DaVinci Resolve",
          description: "Resolve executable used for finishing hand-off.",
          valueType: "path",
          value: String.raw`C:\Program Files\Blackmagic Design\DaVinci Resolve\Resolve.exe`,
          scope: "integration",
          owner: "davinci adapter",
          notConsumedReason: `wind-integration-resolve is not a workspace member, so DaVinci control is unavailable (${AUDIT}).`,
        }),
        setting({
          key: "integrations.blenderPath",
          label: "Blender",
          description: "Blender executable used for 3D asset work.",
          valueType: "path",
          value: String.raw`C:\Program Files\Blender Foundation\Blender 4.2\blender.exe`,
          scope: "integration",
          owner: "blender adapter",
          notConsumedReason: `The Blender integration ships without a plugin binary; the path is informational only (${AUDIT}).`,
        }),
        setting({
          key: "integrations.ffmpegPath",
          label: "FFmpeg",
          description: "FFmpeg executable used by capture and export.",
          valueType: "path",
          value: String.raw`C:\ffmpeg\bin\ffmpeg.exe`,
          scope: "integration",
          owner: "wind-capture",
        }),
      ],
    },
    {
      id: "security",
      label: "Security",
      description: "Privacy mode and the OS credential store.",
      settings: [
        setting({
          key: "security.privacyMode",
          label: "Privacy mode",
          description: "Whether provider calls are allowed at all.",
          valueType: "select",
          value: "provider_allowed",
          owner: "wind host",
          options: [
            { label: "Local only", value: "local_only" },
            { label: "Provider allowed", value: "provider_allowed" },
          ],
          notConsumedReason: `The host does not read privacy_mode on boot; the value is written to app.json only (${AUDIT}).`,
        }),
        setting({
          key: "security.credentialStore",
          label: "Credential store",
          description: "OS keychain entry used by the router provider pool.",
          valueType: "secret-ref",
          value: null,
          source: "os-credential",
          owner: "router credentials",
        }),
      ],
    },
    {
      id: "updates",
      label: "Updates",
      description: "Release channel and update state.",
      settings: [
        setting({
          key: "updates.channel",
          label: "Channel",
          description: "Release channel the installer follows.",
          valueType: "select",
          value: "stable",
          options: [
            { label: "Stable", value: "stable" },
            { label: "Beta", value: "beta" },
          ],
        }),
      ],
    },
    {
      id: "diagnostics",
      label: "Diagnostics",
      description: "Logging and diagnostic bundle export.",
      settings: [
        setting({
          key: "diagnostics.logLevel",
          label: "Log level",
          description: "Host log verbosity.",
          valueType: "select",
          value: "info",
          scope: "runtime",
          hotReload: true,
          owner: "wind host",
          options: [
            { label: "Error", value: "error" },
            { label: "Warn", value: "warn" },
            { label: "Info", value: "info" },
            { label: "Debug", value: "debug" },
            { label: "Trace", value: "trace" },
          ],
        }),
        setting({
          key: "diagnostics.logDirectory",
          label: "Log directory",
          description: "Where the host writes its logs.",
          valueType: "path",
          value: String.raw`C:\Users\operator\AppData\Local\WindAgent\stable\logs`,
          scope: "runtime",
          owner: "wind host",
          notConsumedReason: `The host writes to its own log directory and never reads this value back (${AUDIT}).`,
        }),
        setting({
          key: "diagnostics.redactSecrets",
          label: "Redact secrets",
          description: "Strip credentials from diagnostic bundles.",
          valueType: "boolean",
          value: true,
          scope: "runtime",
          owner: "wind host",
        }),
      ],
    },
    {
      id: "about",
      label: "About",
      description: "Versions, build digest and licenses.",
      settings: [
        setting({
          key: "about.appVersion",
          label: "App version",
          description: "Desktop shell version.",
          valueType: "string",
          value: "0.1.0",
          source: "runtime-state",
          owner: "desktop app",
        }),
        setting({
          key: "about.hostVersion",
          label: "Host version",
          description: "Wind host version.",
          valueType: "string",
          value: "0.1.0",
          source: "runtime-state",
          owner: "wind host",
        }),
      ],
    },
  ];
}

const STORAGE_REPORT: StorageReport = {
  roots: [
    {
      key: "runtime-data",
      label: "Runtime data",
      path: String.raw`C:\Users\operator\AppData\Local\WindAgent\stable`,
      bytes: 12_400_000_000,
      files: 8421,
    },
    {
      key: "cache",
      label: "Cache",
      path: String.raw`C:\Users\operator\AppData\Local\WindAgent\stable\cache`,
      bytes: 3_100_000_000,
      files: 512,
    },
    {
      key: "assets",
      label: "Asset store",
      path: String.raw`D:\code_ca_nhan\some-project\assets`,
      bytes: 184_000_000_000,
      files: 128_400,
    },
    {
      key: "recordings",
      label: "Recordings",
      path: String.raw`D:\code_ca_nhan\some-project\recordings`,
      bytes: null,
      files: null,
    },
  ],
  diskFreeBytes: 500_000_000_000,
  diskTotalBytes: 2_000_000_000_000,
  measuredAt: Date.now(),
};

const UPDATE_STATUS: UpdateStatus = {
  currentVersion: "0.1.0",
  channel: "stable",
  latestVersion: null,
  state: "unsupported",
  lastCheckedAt: null,
  message:
    "The Foundation host exposes no update feed; the packaged installer owns updates. This state is honest, not an error.",
};

const ABOUT: AboutInfo = {
  appVersion: "0.1.0",
  hostVersion: "0.1.0",
  routerVersion: "0.1.0",
  localRuntimeVersion: null,
  databaseVersion: "0016",
  buildDigest: "mock-build",
  license: "Proprietary — internal preview",
  links: [
    { label: "Documentation", url: "https://windagent.example/docs" },
    { label: "Release notes", url: "https://windagent.example/releases" },
  ],
};

/* ------------------------------------------------------------ handlers -- */

export function registerSettingsMocks(): void {
  let revision = 1;
  const defaults = buildSections();
  let catalog: SettingsCatalog = { revision: "rev-1", updatedAt: Date.now(), sections: defaults };

  const refresh = (sections: SettingsSection[]): SettingsCatalog => {
    revision += 1;
    catalog = { revision: `rev-${revision}`, updatedAt: Date.now(), sections };
    return catalog;
  };

  registerMockHandler("settings_catalog_get", async () =>
    sceneTrimsToEmpty() ? { ...catalog, sections: [] } : catalog,
  );

  registerMockHandler("settings_value_set", async (raw) => {
    const { query } = raw as { query: SetSettingRequest };
    const sections = catalog.sections.map((section) => ({
      ...section,
      settings: section.settings.map((descriptor) =>
        descriptor.key === query.key ? { ...descriptor, value: coerceValue(descriptor, query.value) } : descriptor,
      ),
    }));
    return refresh(sections);
  });

  registerMockHandler("settings_reset_section", async (raw) => {
    const { query } = raw as { query: ResetSectionRequest };
    const pristine = defaults.find((section) => section.id === query.section);
    const sections = catalog.sections.map((section) =>
      section.id === query.section && pristine ? structuredClone(pristine) : section,
    );
    return refresh(sections);
  });

  registerMockHandler("settings_storage_get", async () => STORAGE_REPORT);
  registerMockHandler("settings_updates_get", async () => UPDATE_STATUS);
  registerMockHandler("settings_about_get", async () => ABOUT);
}

function coerceValue(descriptor: SettingDescriptor, value: unknown): unknown {
  if (descriptor.valueType === "number") {
    const parsed = Number(value);
    return Number.isFinite(parsed) ? parsed : descriptor.value;
  }
  if (descriptor.valueType === "boolean") return value === true || value === "true";
  return value;
}
