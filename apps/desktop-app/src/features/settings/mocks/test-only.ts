/**
 * Vitest-only fixtures for `features/settings`.
 *
 * The real backend (`desktop/07-settings`) assembles the catalog from
 * `desktop-app.json`, `config/providers.toml`, live host status and measured
 * storage; `app/bootstrap/mocks.ts` no longer registers settings handlers, so
 * `call()` falls through to Tauri IPC in the app. Tests import this module
 * explicitly and register the handlers themselves.
 *
 * Fixtures mirror the real catalog (`apps/desktop-app/src/core/settings_catalog.rs`):
 * same keys, scope/source/restart/hot-reload/owner metadata and the same
 * not-consumed reasons (the strings a user actually sees). When the real
 * catalog changes, this file is the one place the tests follow.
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

const LANGUAGE_NOT_CONSUMED =
  "The shell ships one language and has no i18n layer; this row is a projection, not a switch.";

const BUDGET_NOT_CONSUMED =
  "The desktop app persists this value, but no runtime path enforces a USD ceiling: wind-host's budgets are token/time budgets (agent budget ledger), never USD. Treat the number as an operator note, not a guard (audit 2026-10-06).";

const PRIVACY_NOT_CONSUMED =
  "The privacy posture is stored in desktop-app.json but wind-host never reads it; provider dispatch is governed by config/providers.toml and config/policy.toml. Changing this row does not stop or allow provider traffic (audit 2026-10-06).";

const RECORDING_NOT_CONSUMED =
  "wind-capture implements WGC/WASAPI/FFmpeg, but no product path wires its runtime to the desktop yet (wind_agent_v1.md section 16); the profile is stored for that integration and has no effect today.";

const DENSITY_NOT_CONSUMED = "The shell ships one density; the row is a projection, not a switch.";

const CHANNEL_NOT_CONSUMED = "The channel is fixed per installation; no updater consumes this row.";

function setting(init: Omit<SettingDescriptor, "scope" | "source" | "requiresRestart" | "hotReload" | "owner"> & Partial<Pick<SettingDescriptor, "scope" | "source" | "requiresRestart" | "hotReload" | "owner">>): SettingDescriptor {
  return {
    scope: "app",
    source: "app-json",
    requiresRestart: false,
    hotReload: false,
    owner: "desktop-app",
    ...init,
  };
}

function buildSections(): SettingsSection[] {
  return [
    {
      id: "general",
      label: "General",
      description: "Language and startup behaviour of the shell.",
      settings: [
        setting({
          key: "general.language",
          label: "Language",
          description: "Interface language for the desktop shell.",
          valueType: "string",
          value: "en",
          source: "runtime-state",
          owner: "desktop shell",
          notConsumedReason: LANGUAGE_NOT_CONSUMED,
        }),
      ],
    },
    {
      id: "workspace",
      label: "Workspace",
      description: "The directory the host opens.",
      settings: [
        setting({
          key: "workspace.root",
          label: "Workspace root",
          description: "The host opens this directory; config/providers.toml and the runtime data live under it.",
          valueType: "path",
          value: String.raw`D:\code_ca_nhan\some-project`,
          requiresRestart: true,
          owner: "desktop-app (consumed by wind-host at boot)",
        }),
      ],
    },
    {
      id: "storage",
      label: "Storage",
      description: "Where runtime data, artifacts and recordings live.",
      settings: [
        storageRoot("storage.runtime-data", "Runtime data (host)", String.raw`D:\code_ca_nhan\some-project\.wind`),
        storageRoot("storage.assets", "Asset library", String.raw`D:\code_ca_nhan\some-project\assets`),
        storageRoot("storage.desktop-data", "Desktop app data", String.raw`C:\Users\operator\AppData\Local\WindAgent\stable\desktop`),
        storageRoot("storage.artifacts", "Channel artifacts", String.raw`C:\Users\operator\AppData\Local\WindAgent\stable\artifacts`),
        storageRoot("storage.recordings", "Recording output", String.raw`C:\Users\operator\AppData\Local\WindAgent\stable\recordings`),
      ],
    },
    {
      id: "runtime",
      label: "Runtime",
      description: "Host status, model and worker limits.",
      settings: [
        setting({
          key: "runtime.hostStatus",
          label: "Host status",
          description: "Liveness reported by the host process over the control pipe.",
          valueType: "string",
          value: "OFFLINE",
          scope: "runtime",
          source: "runtime-state",
          hotReload: true,
          owner: "wind-host",
        }),
        setting({
          key: "runtime.model",
          label: "Model",
          description: "The model wind-host composes the agent with. A change is written to config/providers.toml and applied when the host next starts.",
          valueType: "string",
          value: "nex-agi/nex-n2.5-mini:free",
          scope: "runtime",
          requiresRestart: true,
          owner: "wind-host (config/providers.toml)",
        }),
        setting({
          key: "runtime.budgetCeilingUsd",
          label: "Budget ceiling",
          description: "Operator-entered monthly ceiling in USD.",
          valueType: "number",
          value: 20,
          owner: "desktop-app (stored only)",
          notConsumedReason: BUDGET_NOT_CONSUMED,
        }),
      ],
    },
    {
      id: "appearance",
      label: "Appearance",
      description: "Shell look and density.",
      settings: [
        setting({
          key: "appearance.density",
          label: "Density",
          description: "Row height and spacing across dense tables.",
          valueType: "string",
          value: "comfortable",
          source: "runtime-state",
          owner: "desktop shell",
          notConsumedReason: DENSITY_NOT_CONSUMED,
        }),
      ],
    },
    {
      id: "recording",
      label: "Recording",
      description: "Capture defaults for screen and audio.",
      settings: [
        setting({
          key: "recording.profile",
          label: "Recording profile",
          description: "Capture profile stored for the recording integration.",
          valueType: "select",
          value: "1080p60",
          owner: "wind-capture (not wired to the desktop yet)",
          options: [
            { label: "1080p60", value: "1080p60" },
            { label: "1600p60", value: "1600p60" },
            { label: "720p30", value: "720p30" },
          ],
          notConsumedReason: RECORDING_NOT_CONSUMED,
        }),
      ],
    },
    {
      id: "integrations",
      label: "Integrations",
      description: "External tools, as actually reported by the host.",
      settings: [],
    },
    {
      id: "security",
      label: "Security",
      description: "Privacy posture and the OS credential store.",
      settings: [
        setting({
          key: "security.privacyMode",
          label: "Privacy mode",
          description: "Operator-entered provider posture, stored on this machine.",
          valueType: "select",
          value: "local_only",
          owner: "desktop-app (stored only)",
          options: [
            { label: "Local only", value: "local_only" },
            { label: "Provider allowed", value: "provider_allowed" },
          ],
          notConsumedReason: PRIVACY_NOT_CONSUMED,
        }),
        setting({
          key: "security.credentialStore",
          label: "Provider credential",
          description: "Stored in the OS credential store (Windows Credential Manager). The value is never read back.",
          valueType: "secret-ref",
          value: false,
          scope: "runtime",
          source: "os-credential",
          hotReload: true,
          owner: "wind-host credential store (read-only)",
        }),
      ],
    },
    {
      id: "updates",
      label: "Updates",
      description: "Channel and update state of this installation.",
      settings: [
        setting({
          key: "updates.channel",
          label: "Channel",
          description: "Operating channel this build was installed for.",
          valueType: "string",
          value: "stable",
          source: "runtime-state",
          owner: "installer",
          notConsumedReason: CHANNEL_NOT_CONSUMED,
        }),
      ],
    },
    {
      id: "diagnostics",
      label: "Diagnostics",
      description: "Logging and diagnostic locations.",
      settings: [
        setting({
          key: "diagnostics.logDirectory",
          label: "Log directory",
          description: "Where this app writes the host's stdout/stderr logs.",
          valueType: "path",
          value: String.raw`C:\Users\operator\AppData\Local\WindAgent\stable\desktop\logs`,
          scope: "runtime",
          source: "runtime-state",
          owner: "desktop-app",
        }),
      ],
    },
    {
      id: "about",
      label: "About",
      description: "Versions and build identity.",
      settings: [
        setting({
          key: "about.appVersion",
          label: "App version",
          description: "Desktop shell build version.",
          valueType: "string",
          value: "0.1.0",
          source: "runtime-state",
          owner: "desktop-app",
        }),
        setting({
          key: "about.buildDigest",
          label: "Build digest",
          description: "SHA-256 of the running executable.",
          valueType: "string",
          value: "test-build-digest",
          source: "runtime-state",
          owner: "desktop-app",
        }),
      ],
    },
  ];
}

function storageRoot(key: string, label: string, path: string): SettingDescriptor {
  return setting({
    key,
    label,
    description: `Measured root: ${path}`,
    valueType: "path",
    value: path,
    scope: "runtime",
    source: "runtime-state",
    hotReload: true,
    owner: "measured on disk",
  });
}

/** Writable defaults per section, used by `settings_reset_section`. */
const DEFAULTS: Record<string, Record<string, unknown>> = {
  workspace: { "workspace.root": String.raw`D:\code_ca_nhan\some-project` },
  runtime: { "runtime.model": "nex-agi/nex-n2.5-mini:free", "runtime.budgetCeilingUsd": 20 },
  recording: { "recording.profile": "1080p60" },
  security: { "security.privacyMode": "local_only" },
};

const STORAGE_REPORT: StorageReport = {
  roots: [
    { key: "runtime-data", label: "Runtime data (host)", path: String.raw`D:\code_ca_nhan\some-project\.wind`, bytes: 12_400_000_000, files: 8421 },
    { key: "assets", label: "Asset library", path: String.raw`D:\code_ca_nhan\some-project\assets`, bytes: 184_000_000_000, files: 128_400 },
    { key: "desktop-data", label: "Desktop app data", path: String.raw`C:\Users\operator\AppData\Local\WindAgent\stable\desktop`, bytes: 1_200_000, files: 38 },
    { key: "artifacts", label: "Channel artifacts", path: String.raw`C:\Users\operator\AppData\Local\WindAgent\stable\artifacts`, bytes: null, files: null },
    { key: "recordings", label: "Recording output", path: String.raw`C:\Users\operator\AppData\Local\WindAgent\stable\recordings`, bytes: null, files: null },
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
    "This build ships no update feed; the packaged installer owns updates. Nothing was checked, so no version is claimed.",
};

const ABOUT: AboutInfo = {
  appVersion: "0.1.0",
  hostVersion: null,
  routerVersion: null,
  localRuntimeVersion: null,
  databaseVersion: null,
  buildDigest: "test-build-digest",
  license: "Proprietary",
  links: [],
};

export function registerSettingsTestMocks(): void {
  let catalog: SettingsCatalog = { revision: "test-rev-1", updatedAt: Date.now(), sections: buildSections() };

  registerMockHandler("settings_catalog_get", async () =>
    sceneTrimsToEmpty() ? { ...catalog, sections: [] } : catalog,
  );

  registerMockHandler("settings_value_set", async (raw) => {
    const { query } = raw as { query: SetSettingRequest };
    let matched = false;
    const sections = catalog.sections.map((section) => ({
      ...section,
      settings: section.settings.map((descriptor) => {
        if (descriptor.key !== query.key) return descriptor;
        matched = true;
        return { ...descriptor, value: coerceValue(descriptor, query.value) };
      }),
    }));
    if (!matched) throw new Error(`setting \`${query.key}\` is read-only`);
    catalog = { ...catalog, revision: nextRevision(catalog.revision), updatedAt: Date.now(), sections };
    return catalog;
  });

  registerMockHandler("settings_reset_section", async (raw) => {
    const { query } = raw as { query: ResetSectionRequest };
    const defaults = DEFAULTS[query.section];
    const sections = catalog.sections.map((section) =>
      section.id !== query.section || !defaults
        ? section
        : { ...section, settings: section.settings.map((descriptor) => (descriptor.key in defaults ? { ...descriptor, value: defaults[descriptor.key] } : descriptor)) },
    );
    catalog = { ...catalog, revision: nextRevision(catalog.revision), updatedAt: Date.now(), sections };
    return catalog;
  });

  registerMockHandler("settings_storage_get", async () => STORAGE_REPORT);
  registerMockHandler("settings_updates_get", async () => UPDATE_STATUS);
  registerMockHandler("settings_about_get", async () => ABOUT);
}

function nextRevision(revision: string): string {
  const current = Number(revision.replace(/^test-rev-/, ""));
  return `test-rev-${Number.isFinite(current) ? current + 1 : 2}`;
}

function coerceValue(descriptor: SettingDescriptor, value: unknown): unknown {
  if (descriptor.valueType === "number") {
    const parsed = Number(value);
    return Number.isFinite(parsed) ? parsed : descriptor.value;
  }
  if (descriptor.valueType === "boolean") return value === true || value === "true";
  return value;
}
