/**
 * `features/settings` domain contract. Backend branch: `desktop/07-settings`.
 *
 * The audit's rule (section 36): every setting carries its scope, its source of
 * truth, and whether the runtime actually consumes it. "UI says saved but the
 * runtime never sees it" is the failure mode this metadata exists to prevent.
 */

export type SettingScope = "app" | "runtime" | "integration";
export type SettingSource = "app-json" | "host-config" | "os-credential" | "runtime-state";
export type SettingValueType = "string" | "boolean" | "number" | "select" | "path" | "secret-ref";

export type SettingsSectionId =
  | "general"
  | "workspace"
  | "storage"
  | "runtime"
  | "appearance"
  | "recording"
  | "integrations"
  | "security"
  | "updates"
  | "diagnostics"
  | "about";

export interface SettingOption {
  label: string;
  value: string;
}

export interface SettingDescriptor {
  key: string;
  label: string;
  description: string;
  valueType: SettingValueType;
  value: unknown;
  scope: SettingScope;
  source: SettingSource;
  requiresRestart: boolean;
  hotReload: boolean;
  /** Which subsystem consumes the value; surfaced in the UI. */
  owner: string;
  options?: SettingOption[];
  /** Set when the runtime does not currently consume the value. */
  notConsumedReason?: string;
}

export interface SettingsSection {
  id: SettingsSectionId;
  label: string;
  description: string;
  settings: SettingDescriptor[];
}

export interface SettingsCatalog {
  revision: string;
  sections: SettingsSection[];
  updatedAt: number;
}

export interface SetSettingRequest {
  key: string;
  value: unknown;
}

export interface ResetSectionRequest {
  section: SettingsSectionId;
}

export interface StorageRoot {
  key: string;
  label: string;
  path: string;
  bytes: number | null;
  files: number | null;
}

export interface StorageReport {
  roots: StorageRoot[];
  diskFreeBytes: number | null;
  diskTotalBytes: number | null;
  measuredAt: number;
}

export interface UpdateStatus {
  currentVersion: string;
  channel: string;
  latestVersion: string | null;
  state: "idle" | "checking" | "available" | "up_to_date" | "error" | "unsupported";
  lastCheckedAt: number | null;
  message: string | null;
}

export interface AboutInfo {
  appVersion: string;
  hostVersion: string | null;
  routerVersion: string | null;
  localRuntimeVersion: string | null;
  databaseVersion: string | null;
  buildDigest: string;
  license: string;
  links: { label: string; url: string }[];
}
